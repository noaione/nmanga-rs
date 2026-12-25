//! The view that edits the book file of a release, with the pages of its volumes.

mod facts;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use eframe::egui::{
    Align, Button, CentralPanel, CollapsingHeader, ComboBox, Context, Frame, Id, Label, Layout,
    Margin, Panel, RichText, ScrollArea, Sense, Spinner, TextEdit, Ui, vec2,
};
use nmanga_core::chapters::PageRules;
use nmanga_core::config::{self, Config, Defaults};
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
use crate::pages::{Loaded, MARK, PageGrid};
use crate::parts::{Level, field, file_name, name_field, say_in, steady};
use crate::state::BookState;

/// The columns of the chapters. The title gets what they leave.
const SHORT: f32 = 56.0;
const MENU: f32 = 34.0;
/// The names of the fields.
const NAME: f32 = 74.0;

const QUALITIES: [&str; 3] = ["auto", "LQ", "HQ"];
const BRACKETS: [&str; 3] = ["round", "square", "curly"];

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
            messages: Vec::new(),
        }
    }
}

fn read_pages(path: &Path, context: &Context) -> Result<Loaded, String> {
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    if matches!(&*extension.to_ascii_lowercase(), "pdf" | "epub") {
        return Err(format!(
            "The pages of {} cannot be shown here, so type their numbers on the right",
            file_name(path)
        ));
    }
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

    /// Belongs into every frame, also while another view is shown.
    pub fn update(&mut self, context: &Context) {
        self.follow_pages(context);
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
            .size_range(250.0..=480.0)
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
            });
    }

    /// The facts of the whole book, and its volumes.
    fn volumes(&mut self, ui: &mut Ui) {
        ui.heading("Book");
        let book = &mut self.book.0;
        entry(ui, book, "title", "Title", "needed", facts::text);
        entry(ui, book, "publisher", "Publisher", "needed", facts::text);
        CollapsingHeader::new("More").show_unindented(ui, |ui| {
            let Defaults {
                ripper_credit,
                ripper_email,
                bracket_type,
                ..
            } = &self.defaults;
            entry(ui, book, "credit", "Credit", ripper_credit, facts::text);
            entry(ui, book, "email", "Email", ripper_email, facts::text);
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
                    number => format!("Volume {number}"),
                };
                let mut number = RichText::new(number);
                if is_wrong {
                    number = number.color(palette(ui).error);
                }
                let folder = text_of(volume.get("folder"));
                let folder = file_name(Path::new(&folder));
                let row = Button::new((number, RichText::new(folder).weak()))
                    .selected(at == self.at)
                    .truncate()
                    .min_size(vec2(ui.available_width(), 0.0));
                if ui.add(row).clicked() {
                    to = at;
                }
            }
            if to != self.at {
                (self.at, self.draft) = (to, None);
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
        let Some(volume) = facts::volume_mut(&mut self.book.0, self.at) else {
            return;
        };
        entry(
            ui,
            volume,
            "number",
            "Number",
            "such as 1, or 1-2",
            facts::volume_number,
        );
        entry(ui, volume, "folder", "Folder", "needed", facts::text);

        ui.add_space(10.0);
        ui.heading("Chapters");
        let selected = match &self.loaded {
            Some((_, Ok(loaded))) => {
                let first = self.grid.selection.picked.first();
                first.and_then(|&at| Some(loaded.pages.get(at)?.page.first))
            }
            _ => None,
        };
        chapters(ui, volume, &mistakes, selected);

        let marks = Marks::new(volume);
        let draft = &mut self.draft;
        ui.add_space(10.0);
        page_list(
            ui,
            volume,
            draft,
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
        page_list(
            ui,
            volume,
            draft,
            &PageList {
                key: "color_pages",
                name: "Color pages",
                now: facts::pages_text(marks.colors.iter().copied()),
                hint: "such as 0-3, 8",
                unset: "Not listed, so a workflow looks at each page",
                read: facts::read_pages,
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
        entry(ui, volume, "title", "Title", &series, facts::text);
        entry(ui, volume, "year", "Year", "this year", facts::number);
        entry(ui, volume, "revision", "Revision", "1", facts::number);
        entry(ui, volume, "extra", "Extra", "none", facts::text);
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
        let is_asking = self.file.is_asking();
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

            let is_color = has_some && picked.iter().all(|page| marks.colors.contains(page));
            let color = Button::new("Color").selected(is_color);
            if ui.add_enabled(has_some, color).clicked() {
                facts::set_color(volume, &picked, !is_color);
            }

            ui.add_space(6.0);
            let edit = TextEdit::singleline(&mut self.name).desired_width(110.0);
            let response = ui.add(edit.hint_text("Cover"));
            name_field(ui, &response, "page name", &self.name);
            let name = self.name.trim();
            let can_name = has_some && !name.is_empty();
            if ui.add_enabled(can_name, Button::new("Name")).clicked() {
                facts::set_name(volume, &picked, name);
            }
        });
        let marks = Marks::new(volume);
        let pages = &loaded.pages;
        let known: Vec<_> = pages.iter().map(|page| marks.facts(page)).collect();
        let facts = |at: usize| known[at].clone();
        self.grid.show(ui, loaded, &facts, is_asking);
    }
}

/// A line with a name and a field, for the value at `key`.
fn entry(ui: &mut Ui, object: &mut Object, key: &str, name: &str, hint: &str, value: Read) {
    named(ui, name, |ui| {
        let mut text = text_of(object.get(key));
        let edit = TextEdit::singleline(&mut text).desired_width(f32::INFINITY);
        let response = ui.add(edit.hint_text(hint));
        name_field(ui, &response, name, &text);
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
    named(ui, name, |ui| {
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

fn named(ui: &mut Ui, name: &str, field: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let left = Layout::left_to_right(Align::Center);
        let size = vec2(NAME, ui.spacing().interact_size.y);
        ui.allocate_ui_with_layout(size, left, |ui| {
            ui.set_min_width(NAME);
            ui.weak(name);
        });
        field(ui);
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

fn page_list(ui: &mut Ui, volume: &mut Object, draft: &mut Option<(Id, String)>, list: &PageList) {
    // Its mistake is above other fields.
    let id = ui.scope_id().with(list.key);
    steady(ui, id, |ui| page_list_fields(ui, volume, draft, list));
}

fn page_list_fields(
    ui: &mut Ui,
    volume: &mut Object,
    draft: &mut Option<(Id, String)>,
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
fn chapters(ui: &mut Ui, volume: &mut Object, mistakes: &[Option<String>], selected: Option<u32>) {
    if mistakes.is_empty() {
        ui.weak("None yet");
        return;
    }
    let mut removed = None;
    let list = facts::list_mut(volume, "chapters");
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
        let gaps = ui.spacing().item_spacing.x * 4.0;
        let others = MARK.x + 2.0 * SHORT + MENU + gaps;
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
                let columns: [(&str, f32, &str, Read); 3] = [
                    ("number", SHORT, "chapter", facts::number),
                    ("title", title, "title", facts::text),
                    ("start", SHORT, "first page", facts::number),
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
        click(&mut harness, "Color");
        write(&mut harness, "page name", "Cover");
        click(&mut harness, "Name");
        click(&mut harness, "page 001, chapter 1");
        click_with(&mut harness, "page 002, chapter 1", Modifiers::SHIFT);
        click(&mut harness, "Spread");
        click(&mut harness, "page 003, chapter 1");
        click(&mut harness, "Start a chapter");
        write(&mut harness, "title of row 2", "Home");
        harness.get_by_label("page 000, chapter 1, cover, color");
        harness.get_by_label("page 002, chapter 1, spread 001-002");
        harness.get_by_label("page 004, chapter 2");

        assert_eq!(harness.state().mistakes, [""; 0]);
        let volumes = json(&harness)["volumes"].clone();
        assert_eq!(
            volumes[0]["chapters"][1],
            json!({"number": 2, "start": 3, "title": "Home"})
        );
        assert_eq!(volumes[0]["color_pages"], json!([0]));
        assert_eq!(volumes[0]["spreads"], json!([[1, 2]]));
        assert_eq!(volumes[0]["page_names"], json!({"Cover": [0]}));
        assert_eq!(volumes[1]["number"], 2);

        // Again for the same pages takes it back.
        click(&mut harness, "page 000, chapter 1, cover, color");
        click(&mut harness, "Color");
        assert_eq!(json(&harness)["volumes"][0].get("color_pages"), None);
        click(&mut harness, "Undo");
        assert_eq!(json(&harness)["volumes"][0]["color_pages"], json!([0]));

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
        harness.get_by_label_contains("cannot be shown here");
        // What it does not know stays, and is told.
        assert_eq!(json(&harness), book);
        assert!(harness.state().mistakes[0].contains("`more`"));

        write(&mut harness, "Spreads", "4-");
        assert_eq!(json(&harness), book);
        write(&mut harness, "Spreads", "5");
        assert_eq!(json(&harness)["volumes"][0]["spreads"], json!([[4, 5]]));
        write(&mut harness, "Color pages", "0-2");
        assert_eq!(
            json(&harness)["volumes"][0]["color_pages"],
            json!([0, 1, 2])
        );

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
}
