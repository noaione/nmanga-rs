//! The view that edits the book file of a release, with the pages of its volumes.

mod facts;
mod text;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    Align, Button, CentralPanel, Checkbox, CollapsingHeader, ComboBox, Context, Frame, Id, Key,
    Label, Layout, Margin, Modifiers, Panel, Popup, Rect, Response, RichText, ScrollArea, Sense,
    Shape, Spinner, Stroke, TextEdit, Ui, Vec2, pos2, vec2,
};
use nmanga_core::chapters::PageRules;
use nmanga_core::config::{self, Config, Defaults};
use nmanga_core::contents::{clean_text, clean_title};
use nmanga_core::naming::MANGA_PUBLICATION_TYPES;
use nmanga_orchestra::check_book;
use rfd::FileDialog;
use serde_json::Value;

use facts::{Marks, Object, Read, set, text_of};

pub use facts::is_book;

use crate::drops::outline_drop;
use crate::files::{Next, Now, OpenFile, SAVE, Step};
use crate::history::{History, Version, typed_into};
use crate::look::{chapter_color, palette};
use crate::pages::{LargePlace, Loaded, MARK, PageGrid};
use crate::parts::{Level, field, file_name, name_field, named, say_in, steady};
use crate::state::BookState;

/// The columns of the chapters. The title gets what they leave.
const SHORT: f32 = 56.0;
const MENU: f32 = 34.0;
/// The names of the fields.
const NAME: f32 = 74.0;

const QUALITIES: [&str; 3] = ["auto", "LQ", "HQ"];
const BRACKETS: [&str; 3] = ["round", "square", "curly"];

/// The field that was typed into last, so that a click on a box can put text into it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Target {
    Book(String),
    Volume {
        at: usize,
        key: String,
    },
    Chapter {
        at: usize,
        row: usize,
        key: &'static str,
    },
    PageName,
    Table {
        row: usize,
        column: TableColumn,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PageAction {
    Read,
    Fill,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableColumn {
    Number,
    Title,
    Start,
}

/// Remembers the target only while this field has the focus or was just changed.
fn remember(last: &mut Option<Target>, response: &eframe::egui::Response, target: Option<Target>) {
    if response.has_focus() || response.changed() {
        *last = target;
    }
}

/// A book as the file has it.
#[derive(Clone, Default)]
struct Book(Object);

impl Version for Book {
    type Key = Value;

    fn key(&self) -> Value {
        Value::Object(self.0.clone())
    }
}

pub struct BookView {
    book: Book,
    history: History<Book>,
    pub file: OpenFile,
    /// The volume that is shown.
    at: usize,
    grid: PageGrid,
    /// The pages of this folder, or why there are none.
    loaded: Option<(PathBuf, Result<Loaded, String>)>,
    reading: Option<(PathBuf, Receiver<Result<Loaded, String>>)>,
    defaults: Defaults,
    mistakes: Vec<String>,
    /// The book that these are of.
    checked: Option<Value>,
    /// What is typed as a list of pages, which may not be one yet.
    draft: Option<(Id, String)>,
    /// The name for the pages that are selected.
    name: String,
    /// The OCR models loaded for the reader chosen in Settings, or why they are not there.
    ocr: Option<Result<std::sync::Arc<crate::ocr::Ocr>, String>>,
    /// The lines of the large page and the contents table.
    text: text::TextState,
    /// The field that was typed into last.
    last_field: Option<Target>,
    messages: Vec<(Level, String)>,
}

impl Default for BookView {
    fn default() -> Self {
        let config = config::default_path().filter(|_| !cfg!(test));
        // The workflow tells what is wrong with the config.
        let config = config.and_then(|path| Config::load(&path).ok());
        let history = History::new(&Book::default());
        Self {
            book: Book::default(),
            file: OpenFile::new("book", history.key.clone()),
            history,
            at: 0,
            grid: PageGrid::default(),
            loaded: None,
            reading: None,
            defaults: config.unwrap_or_default().defaults,
            mistakes: Vec::new(),
            checked: None,
            draft: None,
            name: String::new(),
            ocr: None,
            text: text::TextState::default(),
            last_field: None,
            messages: Vec::new(),
        }
    }
}

fn read_pages(path: &Path, context: &Context) -> Result<Loaded, String> {
    Loaded::read(path, PageRules::default(), context)
}

impl BookView {
    /// What to remember when the window closes.
    pub fn state(&self) -> BookState {
        BookState {
            file: self.file.path.clone(),
            recent: self.file.recent.clone(),
            volume: self.at,
        }
    }

    pub fn restore_state(&mut self, state: BookState) {
        self.file.recent = state.recent;
        if let Some(path) = state.file {
            self.open(path);
            let last = facts::volumes(&self.book.0).len().saturating_sub(1);
            self.at = state.volume.min(last);
        }
    }

    fn say(&mut self, level: Level, text: impl Into<String>) {
        self.messages.push((level, text.into()));
    }

    pub fn is_changed(&self) -> bool {
        self.history.key != self.file.saved
    }

    fn show_book(&mut self, book: Object, file: Option<(PathBuf, Vec<u8>)>) {
        self.book = Book(book);
        self.history = History::new(&self.book);
        self.file.show(self.history.key.clone(), file);
        (self.at, self.draft) = (0, None);
        // Another book can have the same folder, but not the same selection.
        self.grid = PageGrid::default();
        self.text = text::TextState::default();
        self.last_field = None;
        self.messages.clear();
    }

    fn read(&mut self, path: PathBuf) {
        let read = fs::read(&path).map_err(|error| error.to_string());
        let read = read.and_then(|text| {
            let file: Value = serde_json::from_slice(&text).map_err(|error| error.to_string())?;
            match file {
                Value::Object(book) if facts::can_show(&Value::Object(book.clone())) => {
                    Ok((book, text))
                }
                _ => Err("it is not a book file, or its `volumes` are no list".to_owned()),
            }
        });
        match read {
            Ok((book, text)) => self.show_book(book, Some((path, text))),
            Err(error) => {
                self.say(
                    Level::Error,
                    format!("cannot open {}: {error}", path.display()),
                );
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
        let step = self.file.leave(&self.book.key(), next);
        self.follow_file(step);
    }

    fn follow_file(&mut self, step: Step) {
        match step {
            Step::Stay => {}
            Step::New => self.show_book(Object::new(), None),
            Step::Read(path) => self.read(path),
            Step::Failed(text) => self.say(Level::Error, text),
        }
    }

    /// Does this with the file and what is in it now.
    fn with_file(&mut self, what: impl FnOnce(&mut OpenFile, &Now<'_>) -> Step) {
        let value = self.book.key();
        let title = text_of(self.book.0.get("title"));
        let now = Now {
            value: &value,
            name: &title,
            text: facts::to_text,
            moved: |book, old, new| {
                let mut book = book.clone();
                if let Value::Object(book) = &mut book {
                    facts::move_book(book, old, new);
                }
                book
            },
        };
        let was_saved = value == self.file.saved;
        let folder = self.file.folder().map(Path::to_path_buf);
        let step = what(&mut self.file, &now);
        if self.file.folder() != folder.as_deref() {
            // The folders of the volumes count from the new one, also after an undo.
            let new = self.file.folder().unwrap_or(Path::new("")).to_path_buf();
            let change = |book: &mut Book| facts::move_book(&mut book.0, folder.as_deref(), &new);
            self.history.change_all(change);
            change(&mut self.book);
            self.messages.clear();
        } else if !was_saved && value == self.file.saved {
            self.messages.clear();
            self.history.follow(&self.book, None);
        }
        self.follow_file(step);
    }

    fn save(&mut self, as_other: bool) {
        self.with_file(|file, now| file.save(now, as_other, None));
    }

    fn restore(&mut self, book: Book) {
        self.book = book;
        self.draft = None;
        // The volume that was shown may be gone.
        let last = facts::volumes(&self.book.0).len().saturating_sub(1);
        self.at = self.at.min(last);
    }

    /// Adds these as volumes, or opens the book among them.
    pub fn drop_files(&mut self, files: &[PathBuf]) {
        let is_json = |path: &&PathBuf| {
            let extension = path.extension();
            extension.is_some_and(|extension| extension.eq_ignore_ascii_case("json"))
        };
        match files.iter().find(is_json) {
            Some(book) => self.open(book.clone()),
            None => self.add(files),
        }
    }

    fn add(&mut self, folders: &[PathBuf]) {
        if folders.is_empty() {
            return;
        }
        self.messages.clear();
        self.at = facts::volumes(&self.book.0).len();
        for folder in folders {
            facts::add_volume(&mut self.book.0, folder, self.file.folder());
        }
    }

    /// Where the pages of the volume are.
    fn folder(&self) -> Option<PathBuf> {
        let volume = facts::volumes(&self.book.0).get(self.at)?;
        let folder = volume.get("folder")?.as_str()?.trim();
        let base = self.file.folder().unwrap_or(Path::new(""));
        (!folder.is_empty()).then(|| base.join(folder))
    }

    /// Reads the pages of the volume that is shown, unless that is done.
    fn follow_pages(&mut self, context: &Context) {
        if let Some((path, told)) = &self.reading {
            match told.try_recv() {
                Err(TryRecvError::Empty) => {}
                read => {
                    let gone = "it stopped by itself, which is a bug in nmanga";
                    let read = read.unwrap_or_else(|_| Err(gone.to_owned()));
                    self.loaded = Some((path.clone(), read));
                    self.reading = None;
                }
            }
        }
        let folder = self.folder();
        if self.loaded.as_ref().map(|(path, _)| path) != folder.as_ref() {
            self.loaded = None;
            self.grid = PageGrid::default();
            self.text = text::TextState::default();
            self.last_field = None;
        }
        if let (Some(folder), None, None) = (folder, &self.loaded, &self.reading) {
            let (sender, told) = channel();
            let (path, context) = (folder.clone(), context.clone());
            thread::spawn(move || {
                // Without a window there is nobody to tell.
                let _ = sender.send(read_pages(&path, &context));
                context.request_repaint();
            });
            self.reading = Some((folder, told));
        }
        if let Some((_, Ok(loaded))) = &mut self.loaded {
            loaded.thumbnails.update(context);
        }
    }

    pub fn use_defaults(&mut self, defaults: Defaults) {
        (self.defaults, self.checked) = (defaults, None);
    }

    /// Uses these OCR models, loaded for the reader chosen in Settings.
    pub fn use_ocr(&mut self, ocr: Option<Result<std::sync::Arc<crate::ocr::Ocr>, String>>) {
        self.ocr = ocr;
    }

    /// Puts text from a box into the field that was typed into last, cleaned up.
    fn paste_text(&mut self, raw: &str) {
        let Some(target) = self.last_field.clone() else {
            return;
        };
        let title = match &target {
            Target::Chapter { key, .. } => *key == "title",
            Target::Volume { key, .. } => key == "title",
            Target::Book(key) => key == "title",
            Target::Table { column, .. } => *column == TableColumn::Title,
            Target::PageName => false,
        };
        let cleaned = if title {
            clean_title(raw)
        } else {
            clean_text(raw)
        };
        let cleaned = cleaned.trim();
        if cleaned.is_empty() {
            return;
        }
        match target {
            Target::Book(key) => facts::set(&mut self.book.0, &key, cleaned, facts::text),
            Target::Volume { at, key } => {
                let Some(volume) = facts::volume_mut(&mut self.book.0, at) else {
                    return;
                };
                let read = match key.as_str() {
                    "number" => facts::volume_number,
                    "year" | "revision" => facts::number,
                    _ => facts::text,
                };
                facts::set(volume, &key, cleaned, read);
            }
            Target::Chapter { at, row, key } => {
                if at != self.at {
                    return;
                }
                let Some(volume) = facts::volume_mut(&mut self.book.0, at) else {
                    return;
                };
                let Some(chapter) = facts::list_mut(volume, "chapters")
                    .get_mut(row)
                    .and_then(Value::as_object_mut)
                else {
                    return;
                };
                let read = match key {
                    "title" => facts::text,
                    "volume" => facts::volume_number,
                    _ => facts::number,
                };
                facts::set(chapter, key, cleaned, read);
            }
            Target::PageName => self.name = cleaned.to_owned(),
            Target::Table { row, column } => {
                let Some(table) = self.text.table.as_mut() else {
                    return;
                };
                let Some(entry) = table.rows.get_mut(row) else {
                    return;
                };
                match column {
                    TableColumn::Number => {
                        entry.number = cleaned.to_owned();
                        entry.notes.clear();
                    }
                    TableColumn::Title => {
                        entry.title = cleaned.to_owned();
                        entry.notes.clear();
                    }
                    TableColumn::Start => {
                        if let Ok(page) = cleaned.parse::<u32>() {
                            table.set_start(row, Some(page));
                            if let Some(entry) = table.rows.get_mut(row) {
                                entry.notes.clear();
                            }
                        }
                    }
                }
            }
        }
    }

    /// Belongs into every frame, also while another view is shown.
    pub fn update(&mut self, context: &Context) {
        self.follow_pages(context);
        self.text.update();
        if self.checked.as_ref() != Some(&self.history.key) {
            self.mistakes = match self.book.0.is_empty() {
                true => Vec::new(),
                false => check_book(&self.history.key, &self.defaults),
            };
            self.checked = Some(self.history.key.clone());
        }
    }

    /// The first mistake at this place, such as `volume 2`.
    fn mistake(&self, place: &str) -> Option<&str> {
        let mut mistakes = self.mistakes.iter();
        mistakes.find_map(|text| text.strip_prefix(place)?.strip_prefix(": "))
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.shortcuts(ui);
        let side = Frame::new().fill(ui.visuals().panel_fill);
        Panel::top("book")
            .frame(side.inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| self.toolbar(ui));
        Panel::left("volumes")
            .resizable(true)
            .default_size(290.0)
            .size_range(180.0..=720.0)
            .frame(side.inner_margin(Margin::same(16)))
            .show(ui, |ui| self.volumes(ui));
        let has_volume = self.at < facts::volumes(&self.book.0).len();
        if has_volume {
            Panel::right("volume")
                .resizable(true)
                .default_size(380.0)
                .size_range(320.0..=640.0)
                .frame(side.inner_margin(Margin::same(16)))
                .show(ui, |ui| {
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        // The bar would be over the fields.
                        ui.set_width(ui.available_width() - 10.0);
                        self.volume(ui);
                    });
                });
        }
        if !self.mistakes.is_empty() || !self.messages.is_empty() {
            Panel::bottom("book messages")
                .frame(side.inner_margin(Margin::symmetric(16, 10)))
                .show(ui, |ui| self.messages(ui));
        }
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(palette(ui).canvas)
                    .inner_margin(Margin::symmetric(16, 0)),
            )
            .show(ui, |ui| {
                let all = ui.max_rect().expand2(vec2(16.0, 0.0));
                self.pages(ui);
                outline_drop(ui, all);
            });

        if self.file.is_asking() {
            self.with_file(|file, now| file.ask(ui.ctx(), now));
        }
        self.history.follow(&self.book, typed_into(ui));
    }

    fn shortcuts(&mut self, ui: &Ui) {
        if self.file.is_asking() {
            return;
        }
        if ui.input_mut(|input| input.consume_shortcut(&SAVE)) {
            self.save(false);
        }
        if let Some(book) = self.history.keys(ui) {
            self.restore(book);
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui.button("New").clicked() {
                self.leave(Next::New);
            }
            if ui.button("Open book…").clicked() {
                self.leave(Next::Open(None));
            }
            if let Some(path) = self.file.recent.menu(ui, self.file.path.as_deref()) {
                self.open(path);
            }
            if ui.button("Save").clicked() {
                self.save(false);
            }
            if ui.button("Save as…").clicked() {
                self.save(true);
            }
            ui.add_space(6.0);
            if let Some(book) = self.history.buttons(ui) {
                self.restore(book);
            }
            ui.add_space(6.0);
            self.file.title(ui, self.is_changed());
        });
    }

    fn messages(&self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 3.0;
        ScrollArea::vertical()
            .max_height(84.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (level, text) in &self.messages {
                    say_in(ui, *level, text);
                }
                for mistake in &self.mistakes {
                    say_in(ui, Level::Error, mistake);
                }
                if let Some(error) = &self.text.error {
                    say_in(ui, Level::Error, error);
                }
            });
    }

    /// The facts of the whole book, and its volumes.
    fn volumes(&mut self, ui: &mut Ui) {
        ui.heading("Book");
        let book = &mut self.book.0;
        let last = &mut self.last_field;
        entry(
            ui,
            book,
            Entry {
                key: "title",
                name: "Title",
                hint: "needed",
                value: facts::text,
                target: Target::Book("title".to_owned()),
            },
            last,
        );
        entry(
            ui,
            book,
            Entry {
                key: "publisher",
                name: "Publisher",
                hint: "needed",
                value: facts::text,
                target: Target::Book("publisher".to_owned()),
            },
            last,
        );
        CollapsingHeader::new("More").show_unindented(ui, |ui| {
            let Defaults {
                ripper_credit,
                ripper_email,
                bracket_type,
                ..
            } = &self.defaults;
            entry(
                ui,
                book,
                Entry {
                    key: "credit",
                    name: "Credit",
                    hint: ripper_credit,
                    value: facts::text,
                    target: Target::Book("credit".to_owned()),
                },
                last,
            );
            entry(
                ui,
                book,
                Entry {
                    key: "email",
                    name: "Email",
                    hint: ripper_email,
                    value: facts::text,
                    target: Target::Book("email".to_owned()),
                },
                last,
            );
            choice(ui, book, "bracket", "Bracket", &BRACKETS, bracket_type);
        });
        ui.add_space(10.0);
        ui.heading("Volumes");
        let mut added = Vec::new();
        ui.horizontal(|ui| {
            let dialog = || match self.file.folder() {
                Some(folder) => FileDialog::new().set_directory(folder),
                None => FileDialog::new(),
            };
            if ui.button("Add folders…").clicked() {
                added.extend(dialog().pick_folders().unwrap_or_default());
            }
            let hint = "An archive, a PDF or an EPUB";
            if ui.button("Add files…").on_hover_text(hint).clicked() {
                added.extend(dialog().pick_files().unwrap_or_default());
            }
        });
        self.add(&added);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            let mut to = self.at;
            for (at, volume) in facts::volumes(&self.book.0).iter().enumerate() {
                let is_wrong = self.mistakes.iter().any(|text| {
                    let rest = text.strip_prefix(&format!("volume {}", at + 1));
                    rest.is_some_and(|rest| rest.starts_with([':', ',']))
                });
                let number = match text_of(volume.get("number")) {
                    number if number.is_empty() => "No number".to_owned(),
                    number => match volume.get("number").and_then(Value::as_array) {
                        Some(range) if range.len() == 2 => format!("Volumes {number}"),
                        _ => format!("Volume {number}"),
                    },
                };
                let mut number = RichText::new(number);
                if is_wrong {
                    number = number.color(palette(ui).error);
                }
                let folder = text_of(volume.get("folder"));
                let shown = file_name(Path::new(&folder));
                let row = Button::new((number, RichText::new(shown).weak()))
                    .selected(at == self.at)
                    .truncate()
                    .min_size(vec2(ui.available_width(), 0.0));
                if ui.add(row).on_hover_text(folder).clicked() {
                    to = at;
                }
            }
            if to != self.at {
                (self.at, self.draft) = (to, None);
                self.text = text::TextState::default();
                self.last_field = None;
            }
        });
    }

    fn volume(&mut self, ui: &mut Ui) {
        let place = format!("volume {}", self.at + 1);
        let mut is_removed = false;
        ui.horizontal(|ui| {
            ui.heading("Volume");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                is_removed = ui.button("Remove").clicked();
            });
        });
        if is_removed {
            facts::list_mut(&mut self.book.0, "volumes").remove(self.at);
            self.at = self.at.saturating_sub(1);
            self.draft = None;
            return;
        }
        if let Some(mistake) = self.mistake(&place) {
            say_in(ui, Level::Error, mistake);
        }
        // The fields of each volume have their own undo.
        let id = Id::unique(("volume", self.at));
        steady(ui, id, |ui| self.volume_fields(ui, &place));
    }

    fn volume_fields(&mut self, ui: &mut Ui, place: &str) {
        let mistakes: Vec<Option<String>> = (1..)
            .take(self.chapters().len())
            .map(|at| self.mistake(&format!("{place}, chapter {at}")))
            .map(|mistake| mistake.map(str::to_owned))
            .collect();
        let series = text_of(self.book.0.get("title"));
        let selected = match &self.loaded {
            Some((_, Ok(loaded))) => {
                let first = self.grid.selection.picked.first();
                first.and_then(|&at| Some(loaded.pages.get(at)?.page.first))
            }
            _ => None,
        };
        let contents_page = self.grid.large_page().and_then(|at| match &self.loaded {
            Some((_, Ok(loaded))) => loaded.pages.get(at).map(|page| page.page.first),
            _ => None,
        });
        let at = self.at;
        let last = &mut self.last_field;
        let table = &mut self.text.table;
        let Some(volume) = facts::volume_mut(&mut self.book.0, at) else {
            return;
        };
        entry(
            ui,
            volume,
            Entry {
                key: "number",
                name: "Number",
                hint: "such as 1, or 1-2 for an omnibus",
                value: facts::volume_number,
                target: Target::Volume {
                    at,
                    key: "number".to_owned(),
                },
            },
            last,
        );
        entry(
            ui,
            volume,
            Entry {
                key: "folder",
                name: "Folder",
                hint: "needed",
                value: facts::text,
                target: Target::Volume {
                    at,
                    key: "folder".to_owned(),
                },
            },
            last,
        );

        ui.add_space(10.0);
        ui.heading("Chapters");
        let mut used_table = false;
        if let Some(table) = table.as_mut() {
            used_table = table_ui(ui, volume, table, last, selected, contents_page);
        } else {
            chapters(ui, volume, &mistakes, selected, at, last);
        }
        if used_table {
            *table = None;
        }

        let marks = Marks::new(volume);
        let draft = &mut self.draft;
        ui.add_space(10.0);
        page_list(
            ui,
            volume,
            draft,
            last,
            &PageList {
                key: "spreads",
                name: "Spreads",
                now: facts::spreads_text(&marks.spreads),
                hint: "such as 4-5, 10-11",
                unset: "Not listed, so a workflow can look for them",
                read: facts::read_spreads,
            },
        );
        ui.add_space(10.0);
        ui.heading("Page names");
        if marks.names.is_empty() {
            ui.weak("None yet");
        }
        for (name, pages) in &marks.names {
            ui.horizontal(|ui| {
                ui.label(name);
                ui.weak(facts::pages_text(pages.iter().copied()));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let remove = ui.button("Remove");
                    if remove
                        .on_hover_text(format!("Remove the name {name}"))
                        .clicked()
                    {
                        facts::remove_name(volume, name);
                    }
                });
            });
        }

        ui.add_space(10.0);
        ui.heading("Release");
        let release_fields: [(&str, &str, &str, Read); 4] = [
            ("title", "Title", series.as_str(), facts::text),
            ("year", "Year", "this year", facts::number),
            ("revision", "Revision", "1", facts::number),
            ("extra", "Extra", "none", facts::text),
        ];
        for (key, name, hint, value) in release_fields {
            entry(
                ui,
                volume,
                Entry {
                    key,
                    name,
                    hint,
                    value,
                    target: Target::Volume {
                        at,
                        key: key.to_owned(),
                    },
                },
                last,
            );
        }
        let publications = MANGA_PUBLICATION_TYPES.map(|kind| kind.name);
        let usual = &self.defaults.release_publication_type;
        choice(
            ui,
            volume,
            "publication",
            "Publication",
            &publications,
            usual,
        );
        choice(ui, volume, "quality", "Quality", &QUALITIES, "auto");
        let mut is_oneshot = volume.get("oneshot").and_then(Value::as_bool) == Some(true);
        let oneshot = ui.checkbox(&mut is_oneshot, "Oneshot");
        if oneshot
            .on_hover_text("Names say `OShot` instead of a volume")
            .changed()
        {
            match is_oneshot {
                true => drop(volume.insert("oneshot".to_owned(), true.into())),
                false => drop(volume.shift_remove("oneshot")),
            }
        }
    }

    fn chapters(&self) -> &[Value] {
        let volume = facts::volumes(&self.book.0).get(self.at);
        let chapters = volume.and_then(|volume| volume.get("chapters")?.as_array());
        chapters.map_or(&[], Vec::as_slice)
    }

    /// The pages of the volume, and what can be said of those that are selected.
    fn pages(&mut self, ui: &mut Ui) {
        self.tag_keys(ui);
        let is_asking = self.file.is_asking();
        let large_at = self.grid.large_page();
        let has_lines = large_at.is_some_and(|at| self.text.of_page(at).is_some());
        let is_reading = self.text.is_reading();
        let Some((_, Ok(loaded))) = &mut self.loaded else {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() * 0.42);
                match &self.loaded {
                    _ if self.reading.is_some() => drop(ui.add(Spinner::new().size(28.0))),
                    Some((path, Err(error))) => {
                        ui.heading(format!("There are no pages of {}", file_name(path)));
                        ui.add(Label::new(RichText::new(error).weak()).wrap());
                    }
                    _ => {
                        ui.heading("Drop the volumes of a book here");
                    }
                }
            });
            return;
        };
        let Some(volume) = facts::volume_mut(&mut self.book.0, self.at) else {
            return;
        };
        let picked = self.grid.selection.picked.iter();
        let picked = picked.filter_map(|&at| loaded.pages.get(at));
        let images = picked.clone().count();
        let picked: Vec<u32> = picked.flat_map(facts::numbers).collect();
        let marks = Marks::new(volume);
        if loaded.pages.is_empty() {
            ui.add_space(12.0);
            ui.weak("There are no images in it");
            return;
        }
        ui.add_space(12.0);
        let mut pending = None;
        ui.horizontal_wrapped(|ui| {
            let has_some = !picked.is_empty();
            let first = picked.first().copied().unwrap_or_default();
            let is_new = has_some && !marks.starts_chapter(first);
            let start = ui.add_enabled(is_new, Button::new("Start a chapter"));
            if start
                .on_hover_text("On the first page that is selected")
                .clicked()
            {
                facts::start_chapter(volume, first);
            }

            let is_spread = marks.has_spread(&picked);
            let fits = images > 1 && facts::follow_each_other(&picked);
            let spread = Button::new("Spread").selected(is_spread);
            let spread = ui.add_enabled(is_spread || fits, spread);
            if spread
                .on_hover_text("The selected pages are one picture")
                .on_disabled_hover_text("Select the pages of one spread, which follow each other")
                .clicked()
            {
                facts::set_spread(volume, &picked, !is_spread);
            }

            ui.add_space(6.0);
            let edit = TextEdit::singleline(&mut self.name).desired_width(110.0);
            let response = ui.add(edit.hint_text("Cover"));
            name_field(ui, &response, "page name", &self.name);
            remember(&mut self.last_field, &response, Some(Target::PageName));
            let name = self.name.trim();
            let can_name = has_some && !name.is_empty();
            if ui.add_enabled(can_name, Button::new("Name")).clicked() {
                facts::set_name(volume, &picked, name);
            }

            ui.add_space(6.0);
            let read = ui.add_enabled(
                large_at.is_some() && !is_asking && !is_reading,
                Button::new(if is_reading {
                    "Reading…"
                } else {
                    "Read text"
                }),
            );
            let read = match &self.ocr {
                None => read.on_hover_text("Choose the PP-OCRv6 reader model in Settings first"),
                Some(Err(_)) => read.on_hover_text("The reader model in Settings cannot be used"),
                Some(Ok(_)) => read.on_hover_text("Find the text lines on the large page"),
            };
            if read.clicked() {
                pending = Some(PageAction::Read);
            }
            let fill = ui
                .add_enabled(has_lines, Button::new("Fill in chapters"))
                .on_hover_text("Turn the lines of this page into a table of chapters");
            if fill.clicked() {
                pending = Some(PageAction::Fill);
            }
        });
        let marks = Marks::new(volume);
        let pages = &loaded.pages;
        let known: Vec<_> = pages.iter().map(|page| marks.facts(page)).collect();
        let facts = |at: usize| known[at].clone();
        self.grid.show(ui, loaded, &facts, is_asking);
        let large_at = self.grid.large_page();
        self.text.leave_page(large_at);
        let place = self.grid.large_place();
        let response = self.grid.large_response().cloned();
        if let (Some(place), Some(response), Some(at)) = (place, response, large_at) {
            self.overlay(ui, place, &response, at);
        }
        match pending {
            Some(PageAction::Read) => {
                if let Some(at) = large_at {
                    let context = ui.ctx().clone();
                    self.begin_read(at, None, &context);
                }
            }
            Some(PageAction::Fill) => {
                self.text.fill();
            }
            None => {}
        }
    }

    /// Reads the lines of the large page, or only a part of it.
    fn begin_read(&mut self, at: usize, region: Option<[f32; 4]>, context: &Context) {
        let ocr = match &self.ocr {
            None => {
                self.text.fail(
                    "Choose the PP-OCRv6 reader ONNX file in the Settings tab before reading text"
                        .to_owned(),
                );
                return;
            }
            Some(Err(error)) => {
                self.text
                    .fail(format!("Cannot use the reader model: {error}"));
                return;
            }
            Some(Ok(ocr)) => ocr.clone(),
        };
        let Some((_, Ok(loaded))) = &self.loaded else {
            return;
        };
        let source = loaded.thumbnails.page_source();
        self.text.read(at, source, ocr, region, context);
    }

    /// The C, O and S keys, which do what their buttons do for the selected pages.
    fn tag_keys(&mut self, ui: &Ui) {
        if self.file.is_asking()
            || ui.ctx().text_edit_focused()
            || typed_into(ui).is_some()
            || Popup::is_any_open(ui.ctx())
        {
            return;
        }
        let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
        let (chapter, spread) = (pressed(Key::C), pressed(Key::S));
        if !(chapter || spread) {
            return;
        }
        let Some((_, Ok(loaded))) = &self.loaded else {
            return;
        };
        let picked: Vec<u32> = self
            .grid
            .selection
            .picked
            .iter()
            .filter_map(|&at| loaded.pages.get(at))
            .flat_map(facts::numbers)
            .collect();
        if picked.is_empty() {
            return;
        }
        let Some(volume) = facts::volume_mut(&mut self.book.0, self.at) else {
            return;
        };
        let marks = Marks::new(volume);
        let first = picked[0];
        if chapter && !marks.starts_chapter(first) {
            facts::start_chapter(volume, first);
        }
        if spread {
            let is_spread = marks.has_spread(&picked);
            if is_spread || (picked.len() > 1 && facts::follow_each_other(&picked)) {
                facts::set_spread(volume, &picked, !is_spread);
            }
        }
    }

    /// Draws the boxes of the lines over the large page, takes the clicks, and reads a drag.
    #[cfg(test)]
    fn set_lines(&mut self, at: usize, size: [u32; 2], lines: Vec<nmanga_core::contents::Line>) {
        self.text.page = Some(text::PageText { at, size, lines });
        self.text.table = None;
        self.text.error = None;
    }

    fn overlay(&mut self, ui: &mut Ui, place: LargePlace, response: &Response, at: usize) {
        let Some(page) = self.text.of_page(at).cloned() else {
            return;
        };
        let context = ui.ctx().clone();
        let painter = ui
            .painter()
            .with_clip_rect(place.viewport.intersect(ui.clip_rect()));
        let hover = response.hover_pos().filter(|pos| place.page.contains(*pos));
        let mut hovered = None;
        for (index, line) in page.lines.iter().enumerate() {
            let points = box_points(line, place.page, page.size);
            let inside = hover.is_some_and(|pos| point_in_box(pos, line, place.page, page.size));
            if inside {
                hovered = Some(index);
            }
            let color = match inside {
                true => palette(ui).accent,
                false => palette(ui).warning,
            };
            painter.add(Shape::closed_line(points.to_vec(), Stroke::new(2.0, color)));
            if inside {
                painter.text(
                    points[0] + vec2(3.0, -16.0),
                    eframe::egui::Align2::LEFT_BOTTOM,
                    &line.text,
                    eframe::egui::FontId::proportional(12.0),
                    color,
                );
            }
        }

        if response.clicked()
            && let Some(index) = hovered
            && let Some(line) = page.lines.get(index)
        {
            self.paste_text(&line.text.clone());
        }

        if !place.zoomed {
            let pointer = response
                .interact_pointer_pos()
                .or_else(|| ui.ctx().pointer_latest_pos());
            if response.drag_started()
                && let Some(pos) = pointer
            {
                self.text.drag_start = Some([pos.x, pos.y]);
            }
            if response.dragged()
                && let (Some(start), Some(end)) = (self.text.drag_start, pointer)
            {
                let rect = Rect::from_two_pos(pos2(start[0], start[1]), end);
                painter.rect_stroke(
                    rect.intersect(place.page),
                    0.0,
                    Stroke::new(2.0, palette(ui).accent),
                    eframe::egui::StrokeKind::Inside,
                );
            }
            if response.drag_stopped()
                && let Some(start) = self.text.drag_start.take()
                && let Some(end) = pointer
            {
                let rect = Rect::from_two_pos(pos2(start[0], start[1]), end).intersect(place.page);
                if rect.width() > 4.0
                    && rect.height() > 4.0
                    && place.page.width() > 0.0
                    && place.page.height() > 0.0
                {
                    let region = [
                        (rect.min.x - place.page.min.x) / place.page.width(),
                        (rect.min.y - place.page.min.y) / place.page.height(),
                        (rect.max.x - place.page.min.x) / place.page.width(),
                        (rect.max.y - place.page.min.y) / place.page.height(),
                    ];
                    self.begin_read(at, Some(region), &context);
                }
            }
        }
    }
}

fn box_points(
    line: &nmanga_core::contents::Line,
    page: Rect,
    size: [u32; 2],
) -> [eframe::egui::Pos2; 4] {
    let center = pos2(
        page.min.x + line.center[0] * page.width() / size[0] as f32,
        page.min.y + line.center[1] * page.height() / size[1] as f32,
    );
    let half_w = line.size[0] * page.width() / size[0] as f32 / 2.0;
    let half_h = line.size[1] * page.height() / size[1] as f32 / 2.0;
    let (sin, cos) = line.angle.sin_cos();
    let along = Vec2::new(cos, sin);
    let across = Vec2::new(-sin, cos);
    [
        center - along * half_w - across * half_h,
        center + along * half_w - across * half_h,
        center + along * half_w + across * half_h,
        center - along * half_w + across * half_h,
    ]
}

fn point_in_box(
    point: eframe::egui::Pos2,
    line: &nmanga_core::contents::Line,
    page: Rect,
    size: [u32; 2],
) -> bool {
    let center = pos2(
        page.min.x + line.center[0] * page.width() / size[0] as f32,
        page.min.y + line.center[1] * page.height() / size[1] as f32,
    );
    let half_w = line.size[0] * page.width() / size[0] as f32 / 2.0;
    let half_h = line.size[1] * page.height() / size[1] as f32 / 2.0;
    let (sin, cos) = line.angle.sin_cos();
    let delta = point - center;
    let u = delta.x * cos + delta.y * sin;
    let v = -delta.x * sin + delta.y * cos;
    u.abs() <= half_w && v.abs() <= half_h
}

/// The contents table in place of the chapters. Returns whether it was used in the book.
fn table_ui(
    ui: &mut Ui,
    volume: &mut Object,
    table: &mut text::Table,
    last: &mut Option<Target>,
    selected: Option<u32>,
    contents_page: Option<u32>,
) -> bool {
    let mut pending = Vec::new();
    let mut used = false;
    let height = ui.spacing().interact_size.y;
    let gaps = ui.spacing().item_spacing.x * 4.0;
    let others = MARK.x + 2.0 * SHORT + MENU + gaps + 28.0;
    let title = (ui.available_width() - others).max(SHORT);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
        ui.horizontal(|ui| {
            ui.allocate_exact_size(vec2(28.0, MARK.y), Sense::hover());
            ui.allocate_exact_size(MARK, Sense::hover());
            for (heading, width) in [
                ("Chapter", SHORT),
                ("Title", title),
                ("First page", SHORT),
                ("Volume", SHORT),
            ] {
                let left = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(vec2(width, 16.0), left, |ui| {
                    ui.set_min_width(width);
                    ui.label(RichText::new(heading).small().weak());
                });
            }
        });
        for row_at in 0..table.rows.len() {
            let row = &mut table.rows[row_at];
            let notes = row.notes.clone();
            ui.horizontal(|ui| {
                ui.allocate_ui(vec2(28.0, height), |ui| {
                    let checked = row.ticked;
                    let response = ui.add(Checkbox::without_text(&mut row.ticked));
                    response.widget_info(|| {
                        eframe::egui::WidgetInfo::selected(
                            eframe::egui::Role::CheckBox,
                            ui.is_enabled(),
                            checked,
                            format!("use row {}", row_at + 1),
                        )
                    });
                });
                let (rect, _) = ui.allocate_exact_size(MARK, Sense::hover());
                ui.painter().rect_filled(rect, 0.0, chapter_color(row_at));

                let mut number = row.number.clone();
                let response = ui
                    .allocate_ui(vec2(SHORT, height), |ui| {
                        let edit = TextEdit::singleline(&mut number).desired_width(SHORT);
                        ui.add(edit)
                    })
                    .inner;
                name_field(
                    ui,
                    &response,
                    &format!("chapter of row {}", row_at + 1),
                    &number,
                );
                remember(
                    last,
                    &response,
                    Some(Target::Table {
                        row: row_at,
                        column: TableColumn::Number,
                    }),
                );
                if response.changed() {
                    row.number = number;
                    row.notes.clear();
                }

                let mut text_title = row.title.clone();
                let response = ui
                    .allocate_ui(vec2(title, height), |ui| {
                        let edit = TextEdit::singleline(&mut text_title).desired_width(title);
                        ui.add(edit)
                    })
                    .inner;
                name_field(
                    ui,
                    &response,
                    &format!("title of row {}", row_at + 1),
                    &text_title,
                );
                remember(
                    last,
                    &response,
                    Some(Target::Table {
                        row: row_at,
                        column: TableColumn::Title,
                    }),
                );
                if response.changed() {
                    row.title = text_title;
                    row.notes.clear();
                }

                let mut start = row.start.map(|page| page.to_string()).unwrap_or_default();
                let response = ui
                    .allocate_ui(vec2(SHORT, height), |ui| {
                        let edit = TextEdit::singleline(&mut start).desired_width(SHORT);
                        ui.add(edit)
                    })
                    .inner;
                name_field(
                    ui,
                    &response,
                    &format!("first page of row {}", row_at + 1),
                    &start,
                );
                remember(
                    last,
                    &response,
                    Some(Target::Table {
                        row: row_at,
                        column: TableColumn::Start,
                    }),
                );
                if response.changed() {
                    let page = start.trim().parse::<u32>().ok();
                    pending.push((row_at, page));
                    row.notes.clear();
                }

                ui.menu_button("…", |ui| {
                    let start = Button::new("Start on the selected page");
                    if ui.add_enabled(selected.is_some(), start).clicked()
                        && let Some(page) = selected
                    {
                        pending.push((row_at, Some(page)));
                    }
                });
            });
            for note in &notes {
                say_in(ui, Level::Warning, note.message());
            }
        }
    });
    for (row, page) in pending {
        table.set_start(row, page);
    }
    if !table.skipped.is_empty() {
        ui.weak(format!("Skipped: {}", table.skipped.join(", ")));
    }
    if ui.button("Use these").clicked() {
        let chapters = table.chapters();
        if chapters.is_empty() {
            volume.shift_remove("chapters");
        } else {
            volume.insert("chapters".to_owned(), chapters.into());
        }
        if let Some(page) = contents_page {
            let marks = Marks::new(volume);
            let has_name = marks.names.iter().any(|(_, pages)| pages.contains(&page));
            if !has_name {
                facts::set_name(volume, &[page], "ToC");
            }
        }
        used = true;
    }
    used
}

/// A line with a name and a field, for the value at `key`.
struct Entry<'a> {
    key: &'a str,
    name: &'a str,
    hint: &'a str,
    value: Read,
    target: Target,
}

fn entry(ui: &mut Ui, object: &mut Object, entry: Entry<'_>, last: &mut Option<Target>) {
    let Entry {
        key,
        name,
        hint,
        value,
        target,
    } = entry;
    named(ui, NAME, name, |ui| {
        let mut text = text_of(object.get(key));
        let edit = TextEdit::singleline(&mut text).desired_width(f32::INFINITY);
        let response = ui.add(edit.hint_text(hint));
        name_field(ui, &response, name, &text);
        remember(last, &response, Some(target));
        if response.changed() {
            set(object, key, &text, value);
        }
        if !text.is_empty() {
            // The field is often too short for it.
            response.on_hover_text(text);
        }
    });
}

/// The same for one of these words.
fn choice(ui: &mut Ui, object: &mut Object, key: &str, name: &str, words: &[&str], usual: &str) {
    named(ui, NAME, name, |ui| {
        let now = text_of(object.get(key));
        let usual = format!("{usual} (default)");
        let shown = if now.is_empty() { &usual } else { &now };
        let mut new = None;
        ComboBox::from_id_salt(key)
            .selected_text(shown)
            .width(ui.available_width())
            .truncate()
            .show_ui(ui, |ui| {
                if ui.selectable_label(now.is_empty(), &usual).clicked() {
                    new = Some("");
                }
                for word in words {
                    let is_now = now.eq_ignore_ascii_case(word);
                    if ui.selectable_label(is_now, *word).clicked() {
                        new = Some(word);
                    }
                }
            });
        if let Some(new) = new {
            set(object, key, new, facts::text);
        }
    });
}

/// What a volume can say of its pages, or leave to the workflow.
struct PageList {
    key: &'static str,
    name: &'static str,
    now: String,
    hint: &'static str,
    unset: &'static str,
    read: fn(&str) -> Result<Value, String>,
}

fn page_list(
    ui: &mut Ui,
    volume: &mut Object,
    draft: &mut Option<(Id, String)>,
    last: &mut Option<Target>,
    list: &PageList,
) {
    // Its mistake is above other fields.
    let id = ui.scope_id().with(list.key);
    steady(ui, id, |ui| page_list_fields(ui, volume, draft, last, list));
}

fn page_list_fields(
    ui: &mut Ui,
    volume: &mut Object,
    draft: &mut Option<(Id, String)>,
    last: &mut Option<Target>,
    list: &PageList,
) {
    let is_set = volume.contains_key(list.key);
    ui.horizontal(|ui| {
        ui.heading(list.name);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let (name, value) = match is_set {
                true => ("Reset", None),
                false => ("None", Some(Vec::<Value>::new())),
            };
            let button = ui.button(name);
            let hint = match is_set {
                true => list.unset,
                false => "There are none",
            };
            if button.on_hover_text(hint).clicked() {
                *draft = None;
                match value {
                    Some(value) => drop(volume.insert(list.key.to_owned(), value.into())),
                    None => drop(volume.shift_remove(list.key)),
                }
            }
        });
    });
    let id = ui.scope_id().with(list.key);
    let typed = draft.as_ref().filter(|(field, _)| *field == id);
    let mut text = typed.map_or_else(|| list.now.clone(), |(_, text)| text.clone());
    let mistake = match text.trim() {
        "" => None,
        text => (list.read)(text).err(),
    };
    let edit = TextEdit::singleline(&mut text).desired_width(f32::INFINITY);
    // A list that is there and has nothing is not the same as none.
    let hint = if is_set { "none" } else { list.hint };
    let response = field(ui, edit.id(id).hint_text(hint), mistake.as_deref());
    name_field(ui, &response, list.name, &text);
    remember(last, &response, None);
    if response.changed() {
        match text.trim() {
            "" => drop(volume.shift_remove(list.key)),
            text => {
                if let Ok(value) = (list.read)(text) {
                    volume.insert(list.key.to_owned(), value);
                }
            }
        }
        *draft = Some((id, text));
    } else if !response.has_focus() && typed.is_some() {
        *draft = None;
    }
    if let Some(mistake) = mistake {
        say_in(ui, Level::Error, &mistake);
    } else if !is_set {
        response.on_hover_text(list.unset);
    }
}

/// The chapters, with what is wrong with each. `selected` is the first page that is.
fn chapters(
    ui: &mut Ui,
    volume: &mut Object,
    mistakes: &[Option<String>],
    selected: Option<u32>,
    volume_at: usize,
    last: &mut Option<Target>,
) {
    if mistakes.is_empty() {
        ui.weak("None yet");
        return;
    }
    let mut removed = None;
    let list = facts::list_mut(volume, "chapters");
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
        let gaps = ui.spacing().item_spacing.x * 4.0;
        let others = MARK.x + 3.0 * SHORT + MENU + gaps;
        let title = (ui.available_width() - others).max(SHORT);
        let height = ui.spacing().interact_size.y;
        ui.horizontal(|ui| {
            ui.allocate_exact_size(MARK, Sense::hover());
            for (heading, width) in [("Chapter", SHORT), ("Title", title), ("First page", SHORT)] {
                let left = Layout::left_to_right(Align::Center);
                ui.allocate_ui_with_layout(vec2(width, 16.0), left, |ui| {
                    ui.set_min_width(width);
                    ui.label(RichText::new(heading).small().weak());
                });
            }
        });
        for (at, chapter) in list.iter_mut().enumerate() {
            let mistake = mistakes.get(at).and_then(Option::as_deref);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(MARK, Sense::hover());
                ui.painter().rect_filled(rect, 0.0, chapter_color(at));
                let columns: [(&str, f32, &str, Read); 4] = [
                    ("number", SHORT, "chapter", facts::number),
                    ("title", title, "title", facts::text),
                    ("start", SHORT, "first page", facts::number),
                    ("volume", SHORT, "volume", facts::volume_number),
                ];
                if let Some(chapter) = chapter.as_object_mut() {
                    for (key, width, name, value) in columns {
                        let mut text = text_of(chapter.get(key));
                        let edit = TextEdit::singleline(&mut text).desired_width(width);
                        let mistake = mistake.filter(|_| key != "title");
                        let response = ui
                            .allocate_ui(vec2(width, height), |ui| field(ui, edit, mistake))
                            .inner;
                        name_field(ui, &response, &format!("{name} of row {}", at + 1), &text);
                        remember(
                            last,
                            &response,
                            Some(Target::Chapter {
                                at: volume_at,
                                row: at,
                                key,
                            }),
                        );
                        if response.changed() {
                            set(chapter, key, &text, value);
                        }
                    }
                } else {
                    ui.weak("This is no chapter");
                }
                ui.menu_button("…", |ui| {
                    let start = Button::new("Start on the selected page");
                    if ui.add_enabled(selected.is_some(), start).clicked()
                        && let (Some(page), Some(chapter)) = (selected, chapter.as_object_mut())
                    {
                        chapter.insert("start".to_owned(), page.into());
                    }
                    if ui.button("Remove").clicked() {
                        removed = Some(at);
                    }
                });
            });
        }
    });
    if let Some(at) = removed {
        list.remove(at);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use eframe::egui::{Modifiers, Role};
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;
    use nmanga_image::codec::white_png;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::look;

    type Window = Harness<'static, BookView>;

    fn window() -> Window {
        Harness::builder()
            .with_size([1440.0, 1000.0])
            .with_step_dt(1.0 / 60.0)
            .with_context_setup(look::apply)
            .build_ui_state(
                |ui, view: &mut BookView| {
                    view.update(ui.ctx());
                    view.show(ui);
                },
                BookView::default(),
            )
    }

    fn volume(dir: &TempDir, name: &str, pages: &[&str]) -> PathBuf {
        let folder = dir.path().join(name);
        fs::create_dir(&folder).unwrap();
        for page in pages {
            fs::write(folder.join(page), white_png((20, 30)).unwrap()).unwrap();
        }
        folder
    }

    /// Until the pages of the volume are there.
    #[track_caller]
    fn wait(harness: &mut Window) {
        let start = Instant::now();
        harness.step();
        while harness.state().loaded.is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "it takes too long"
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

    fn click_with(harness: &mut Window, label: &str, modifiers: Modifiers) {
        harness.get_by_label(label).click_modifiers(modifiers);
        harness.run_steps(3);
    }

    fn write(harness: &mut Window, field: &str, text: &str) {
        let field = |harness: &Window| {
            let mut fields = harness.query_all_by_role_and_label(Role::TextInput, field);
            fields.next().unwrap().focus();
        };
        field(harness);
        harness.step();
        harness
            .input_mut()
            .events
            .push(eframe::egui::Event::Text(text.to_owned()));
        harness.run_steps(3);
    }

    fn json(harness: &Window) -> Value {
        harness.state().book.key()
    }

    #[test]
    fn a_book_is_made_from_the_pages() {
        let dir = TempDir::new().unwrap();
        let pages = ["p000.png", "p001.png", "p002.png", "p003.png", "p004.png"];
        let first = volume(&dir, "v01", &pages);
        let second = volume(&dir, "v02", &["p000.png"]);
        let mut harness = window();
        harness.run_steps(3);
        harness.state_mut().drop_files(&[first, second]);
        wait(&mut harness);
        write(&mut harness, "Title", "Some Manga");
        write(&mut harness, "Publisher", "Some Publisher");

        click(&mut harness, "page 000, no chapter");
        click(&mut harness, "Start a chapter");
        write(&mut harness, "page name", "Cover");
        click(&mut harness, "Name");
        click(&mut harness, "page 001, chapter 1");
        click_with(&mut harness, "page 002, chapter 1", Modifiers::SHIFT);
        click(&mut harness, "Spread");
        click(&mut harness, "page 003, chapter 1");
        click(&mut harness, "Start a chapter");
        write(&mut harness, "title of row 2", "Home");
        write(&mut harness, "volume of row 2", "1-2");
        harness.get_by_label("page 000, chapter 1, cover");
        harness.get_by_label("page 002, chapter 1, spread 001-002");
        harness.get_by_label("page 004, chapter 2");

        assert_eq!(harness.state().mistakes, [""; 0]);
        let volumes = json(&harness)["volumes"].clone();
        assert_eq!(
            volumes[0]["chapters"][1],
            json!({"number": 2, "start": 3, "title": "Home", "volume": [1, 2]})
        );
        assert_eq!(volumes[0]["spreads"], json!([[1, 2]]));
        assert_eq!(volumes[0]["page_names"], json!({"Cover": [0]}));
        assert_eq!(volumes[1]["number"], 2);

        // Again for the same page takes it back.
        click(&mut harness, "page 000, chapter 1, cover");
        write(&mut harness, "page name", "-again");
        click(&mut harness, "Name");
        assert_eq!(
            json(&harness)["volumes"][0]["page_names"],
            json!({"Cover-again": [0]})
        );
        click(&mut harness, "Undo");
        assert_eq!(
            json(&harness)["volumes"][0]["page_names"],
            json!({"Cover": [0]})
        );

        // What is shown may go with an undo.
        harness.state_mut().drop_files(&[dir.path().join("v03")]);
        harness.run_steps(3);
        assert_eq!(harness.state().at, 2);
        click(&mut harness, "Undo");
        assert_eq!(harness.state().at, 1);
        harness.get_by_label_contains("Volume 1").click();
        harness.step();
        wait(&mut harness);

        // Another volume has its own pages.
        harness.get_by_label_contains("Volume 2").click();
        harness.step();
        wait(&mut harness);
        assert!(harness.query_by_label("page 004, no chapter").is_none());
        harness.get_by_label("page 000, no chapter");
    }

    #[test]
    fn fields_stay_in_their_panel() {
        let mut harness = window();
        harness.run_steps(3);
        click(&mut harness, "More");
        harness.run_steps(20);
        let edges = |harness: &Window| {
            let title = harness.get_by_role_and_label(Role::TextInput, "Title");
            let bracket = harness.get_by_role(Role::ComboBox);
            (title.rect().x_range(), bracket.rect().x_range())
        };
        let (title, bracket) = edges(&harness);
        assert_eq!(title, bracket);
        // As narrow as it gets.
        let edge = title.max + 16.0;
        harness.drag_at([edge, 600.0].into());
        harness.run_steps(2);
        harness.hover_at([edge - 200.0, 600.0].into());
        harness.run_steps(2);
        harness.drop_at([edge - 200.0, 600.0].into());
        harness.run_steps(3);
        let (narrow, bracket) = edges(&harness);
        assert!(narrow.max < title.max);
        assert_eq!(narrow, bracket);
    }

    #[test]
    fn folders_follow_the_file() {
        let dir = TempDir::new().unwrap();
        let folder = volume(&dir, "v01", &["p000.png"]);
        let mut harness = window();
        harness
            .state_mut()
            .drop_files(std::slice::from_ref(&folder));
        wait(&mut harness);
        let whole = folder.display().to_string();
        assert_eq!(json(&harness)["volumes"][0]["folder"], *whole);

        let path = dir.path().join("book.json");
        write(&mut harness, "Title", "Some Manga");
        let write_to = path.clone();
        harness
            .state_mut()
            .with_file(move |file, now| file.write(now, write_to, None));
        assert_eq!(json(&harness)["volumes"][0]["folder"], "v01");
        assert!(!harness.state().is_changed());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"folder\": \"v01\""), "{text}");
        // The pages are still those, and so is what was before.
        assert!(harness.state().loaded.is_some());
        harness.run_steps(2);
        click(&mut harness, "Undo");
        assert_eq!(json(&harness)["volumes"][0]["folder"], "v01");
        assert!(harness.state().is_changed());
    }

    fn minimal_pdf() -> Vec<u8> {
        let objects: [(&str, &[u8]); 4] = [
            ("1", b"<< /Type /Catalog /Pages 2 0 R >>"),
            ("2", b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>"),
            (
                "3",
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 20 30] /Contents 4 0 R >>",
            ),
            ("4", b"<< /Length 0 >>\nstream\n\nendstream"),
        ];
        let mut data = b"%PDF-1.4\n".to_vec();
        let mut offsets = vec![0usize];
        for (number, body) in objects {
            offsets.push(data.len());
            data.extend_from_slice(format!("{number} 0 obj\n").as_bytes());
            data.extend_from_slice(body);
            data.extend_from_slice(b"\nendobj\n");
        }
        let xref = data.len();
        data.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes(),
        );
        for offset in offsets.iter().skip(1) {
            data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        data.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        data
    }

    #[test]
    fn a_pdf_volume_shows_its_pages() {
        let dir = TempDir::new().unwrap();
        let pdf = dir.path().join("v01.pdf");
        fs::write(&pdf, minimal_pdf()).unwrap();
        let path = dir.path().join("book.json");
        let book = json!({"volumes": [{"number": 1, "folder": "v01.pdf"}]});
        fs::write(&path, book.to_string()).unwrap();
        let mut harness = window();
        harness.state_mut().open(path);
        wait(&mut harness);
        let loaded = harness.state().loaded.as_ref().unwrap().1.as_ref().unwrap();
        assert_eq!(loaded.pages.len(), 1);
        assert_eq!(loaded.pages[0].page.first, 1);
    }

    #[test]
    fn a_list_is_typed_and_mistakes_are_told() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("book.json");
        let book = json!({
            "title": "Some Manga",
            "publisher": "Some Publisher",
            "volumes": [{"number": 1, "folder": "v01.pdf", "more": 1}],
        });
        fs::write(&path, book.to_string()).unwrap();
        let mut harness = window();
        harness.state_mut().open(path);
        wait(&mut harness);
        harness.get_by_label_contains("cannot read");
        // What it does not know stays, and is told.
        assert_eq!(json(&harness), book);
        assert!(harness.state().mistakes[0].contains("`more`"));

        write(&mut harness, "Spreads", "4-");
        assert_eq!(json(&harness), book);
        write(&mut harness, "Spreads", "5");
        assert_eq!(json(&harness)["volumes"][0]["spreads"], json!([[4, 5]]));
        // The volume is told to be wrong above the field, which keeps the focus.
        let number = |harness: &Window| json(harness)["volumes"][0]["number"].clone();
        write(&mut harness, "Number", "-");
        assert!(harness.state().mistake("volume 1").is_some());
        for key in ["x", "y"] {
            let key = eframe::egui::Event::Text(key.to_owned());
            harness.input_mut().events.push(key);
            harness.run_steps(3);
        }
        assert_eq!(number(&harness), "1-xy");

        // Not one of these can be opened.
        let changed = json(&harness);
        for text in ["[]", "{\"volumes\": 3}", "no json"] {
            let other = dir.path().join("other.json");
            fs::write(&other, text).unwrap();
            harness.state_mut().read(other);
            assert_eq!(json(&harness), changed);
        }
        assert_eq!(harness.state().messages.len(), 3);
    }
    /// Opens the large view of a page by clicking it twice.
    fn open_large(harness: &mut Window, label: &str) {
        let place = harness.get_by_label(label).rect().center();
        for _ in 0..2 {
            harness.drag_at(place);
            harness.drop_at(place);
        }
        harness.run_steps(5);
    }

    #[test]
    fn the_keys_tag_pages_and_z_zooms_the_large_page() {
        let dir = TempDir::new().unwrap();
        let folder = volume(
            &dir,
            "v01",
            &["p000.png", "p001.png", "p002.png", "p003.png"],
        );
        let mut harness = window();
        harness
            .state_mut()
            .drop_files(std::slice::from_ref(&folder));
        wait(&mut harness);

        click(&mut harness, "page 000, no chapter");
        harness.key_press(Key::C);
        harness.run_steps(3);
        assert_eq!(json(&harness)["volumes"][0]["chapters"][0]["number"], 1);
        click(&mut harness, "page 001, chapter 1");
        click_with(&mut harness, "page 002, chapter 1", Modifiers::SHIFT);
        harness.key_press(Key::S);
        harness.run_steps(3);
        assert_eq!(json(&harness)["volumes"][0]["spreads"], json!([[1, 2]]));

        open_large(&mut harness, "page 000, chapter 1");
        harness.get_by_label("large page 000");
        harness.key_press(Key::Z);
        harness.run_steps(3);
        assert!(
            harness
                .state()
                .grid
                .large_place()
                .is_some_and(|place| place.zoomed)
        );
        click(&mut harness, "Fit page");
        assert!(
            !harness
                .state()
                .grid
                .large_place()
                .is_some_and(|place| place.zoomed)
        );
        harness.get_by_label("Actual size");
    }

    #[test]
    fn reading_without_a_reader_says_what_is_missing() {
        let dir = TempDir::new().unwrap();
        let folder = volume(&dir, "v01", &["p000.png"]);
        let mut harness = window();
        harness
            .state_mut()
            .drop_files(std::slice::from_ref(&folder));
        wait(&mut harness);
        open_large(&mut harness, "page 000, no chapter");
        click(&mut harness, "Read text");
        harness.run_steps(3);
        harness.get_by_label_contains("Choose the PP-OCRv6 reader ONNX file");
    }

    #[test]
    fn the_contents_table_corrects_fields_is_used_and_is_taken_back() {
        let dir = TempDir::new().unwrap();
        let folder = volume(&dir, "v01", &["p000.png", "p001.png"]);
        let mut harness = window();
        harness
            .state_mut()
            .drop_files(std::slice::from_ref(&folder));
        wait(&mut harness);
        open_large(&mut harness, "page 000, no chapter");
        let line = |text: &str, x: f32, y: f32, w: f32| nmanga_core::contents::Line {
            text: text.to_owned(),
            confidence: 0.99,
            center: [x, y],
            size: [w, 4.0],
            angle: 0.0,
        };
        harness.state_mut().set_lines(
            0,
            [20, 30],
            vec![
                line("Chapter 1", 4.0, 5.0, 8.0),
                line("First", 10.0, 5.0, 4.0),
                line("5", 17.0, 5.0, 2.0),
                line("Chapter 2", 4.0, 15.0, 8.0),
                line("Title Box", 10.0, 15.0, 6.0),
                line("12", 17.0, 15.0, 2.0),
            ],
        );
        harness.run_steps(2);
        click(&mut harness, "Fill in chapters");
        harness.run_steps(3);
        let field = harness.get_by_role_and_label(Role::TextInput, "title of row 1");
        field.focus();
        harness.run_steps(2);
        assert_eq!(
            harness
                .get_by_role_and_label(Role::TextInput, "title of row 1")
                .value()
                .as_deref(),
            Some("First")
        );
        harness.get_by_label("large page 000").click();
        harness.run_steps(3);
        assert_eq!(
            harness
                .get_by_role_and_label(Role::TextInput, "title of row 1")
                .value()
                .as_deref(),
            Some("Title Box")
        );

        click(&mut harness, "Use these");
        harness.run_steps(3);
        assert_eq!(
            json(&harness)["volumes"][0]["chapters"],
            json!([
                {"number": 1, "title": "Title Box", "start": 0},
                {"number": 2, "title": "Title Box", "start": 12},
            ])
        );
        assert_eq!(
            json(&harness)["volumes"][0]["page_names"],
            json!({"ToC": [0]})
        );
        click(&mut harness, "Undo");
        harness.run_steps(3);
        assert!(json(&harness)["volumes"][0].get("chapters").is_none());
        assert!(json(&harness)["volumes"][0].get("page_names").is_none());
    }
    #[test]
    fn the_volume_side_can_be_dragged_and_knows_an_omnibus() {
        let dir = TempDir::new().unwrap();
        let folder = volume(&dir, "Some Manga with a long name v01-02", &["p000.png"]);
        let mut harness = window();
        harness
            .state_mut()
            .drop_files(std::slice::from_ref(&folder));
        wait(&mut harness);
        assert_eq!(json(&harness)["volumes"][0]["number"], json!([1, 2]));
        harness.get_by_label_contains("Volumes 1-2");
        harness.get_by_label_contains("Some Manga with a long name v01-02");

        let before = harness
            .get_by_role_and_label(Role::TextInput, "Publisher")
            .rect()
            .max
            .x;
        harness.drag_at([before + 16.0, 600.0].into());
        harness.hover_at([before + 136.0, 600.0].into());
        harness.drop_at([before + 136.0, 600.0].into());
        harness.run_steps(3);
        let wider = harness
            .get_by_role_and_label(Role::TextInput, "Publisher")
            .rect()
            .max
            .x;
        assert!(wider > before + 60.0);
    }
}
