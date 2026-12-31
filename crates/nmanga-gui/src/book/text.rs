//! Reading the text lines of a large page, and the table of a contents page.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::thread;

use eframe::egui::Context;
use nmanga_core::contents::{Entry, Line, Note, Parsed, parse};
use serde_json::Value;

use super::facts;
use crate::thumbnails::PageSource;

/// The lines that were read from one page, in their full page pixels.
#[derive(Clone, Debug)]
pub struct PageText {
    pub at: usize,
    pub size: [u32; 2],
    pub lines: Vec<Line>,
}

/// One row of the contents table before it goes into the book.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub ticked: bool,
    pub number: String,
    pub title: String,
    pub printed: Option<u32>,
    pub start: Option<u32>,
    pub notes: Vec<Note>,
}

/// The entries of a contents page, which the user checks and can change before they go in a book.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub rows: Vec<Row>,
    pub skipped: Vec<String>,
}

impl Table {
    /// Makes the rows from the entries. The first chapter always starts on page 0, and the others
    /// on their printed pages.
    pub fn new(parsed: &Parsed) -> Self {
        let rows = parsed
            .entries
            .iter()
            .enumerate()
            .map(|(at, entry)| {
                let Entry {
                    number,
                    title,
                    printed,
                    notes,
                } = entry;
                Row {
                    ticked: true,
                    number: number.map(|number| number.to_string()).unwrap_or_default(),
                    title: title.clone().unwrap_or_default(),
                    printed: *printed,
                    start: match (at, printed) {
                        (0, _) => Some(0),
                        (_, Some(printed)) => Some(*printed),
                        (_, None) => None,
                    },
                    notes: notes.clone(),
                }
            })
            .collect();
        Self {
            rows,
            skipped: parsed.skipped.clone(),
        }
    }

    /// Changes a start, and moves those after it by the same shift. The first chapter stays at 0.
    pub fn set_start(&mut self, at: usize, page: Option<u32>) {
        if at == 0 || at >= self.rows.len() {
            return;
        }
        let row = &mut self.rows[at];
        row.start = page;
        if let (Some(page), Some(printed)) = (page, row.printed) {
            let shift = i64::from(page) - i64::from(printed);
            for later in &mut self.rows[at + 1..] {
                if let Some(printed) = later.printed {
                    let moved = i64::from(printed) + shift;
                    later.start = Some(moved.max(0) as u32);
                }
            }
        }
    }

    /// Replaces the chapters of the volume with the rows that are ticked.
    pub fn chapters(&self) -> Vec<Value> {
        let mut chapters = Vec::new();
        for row in self.rows.iter().filter(|row| row.ticked) {
            let mut chapter = facts::Object::new();
            if !row.number.trim().is_empty() {
                chapter.insert("number".to_owned(), facts::number(row.number.trim()));
            }
            if !row.title.trim().is_empty() {
                chapter.insert("title".to_owned(), row.title.trim().into());
            }
            if let Some(start) = row.start {
                chapter.insert("start".to_owned(), start.into());
            }
            if !chapter.is_empty() {
                chapters.push(chapter.into());
            }
        }
        chapters
    }
}

/// The text of the large page and the work that reads it.
#[derive(Default)]
pub struct TextState {
    /// The lines of the page that is shown.
    pub page: Option<PageText>,
    /// The background reading of a page.
    reading: Option<(usize, Receiver<Result<PageText, String>>)>,
    /// Why the last reading failed, if it did.
    pub error: Option<String>,
    /// The contents table, when it is shown instead of the chapters.
    pub table: Option<Table>,
    /// The pointer was at this place when a drag over the page started.
    pub drag_start: Option<[f32; 2]>,
}

impl TextState {
    /// Takes over the lines that were read.
    pub fn update(&mut self) {
        let done = match self.reading.as_ref() {
            Some((at, told)) => match told.try_recv() {
                Err(TryRecvError::Empty) => return,
                finished => Some((*at, finished)),
            },
            None => None,
        };
        let Some((at, finished)) = done else {
            return;
        };
        self.reading = None;
        match finished {
            Ok(Ok(page)) if page.at == at => {
                self.error = None;
                self.page = Some(page);
                self.table = None;
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => self.error = Some(error),
            Err(_) => self.error = Some("the reading stopped by itself".to_owned()),
        }
    }

    pub fn is_reading(&self) -> bool {
        self.reading.is_some()
    }

    /// The lines of this page, if they were read.
    pub fn of_page(&self, at: usize) -> Option<&PageText> {
        self.page.as_ref().filter(|page| page.at == at)
    }

    /// Forgets the lines and table of the page that was left.
    pub fn leave_page(&mut self, at: Option<usize>) {
        if let Some(page) = &self.page
            && Some(page.at) != at
        {
            self.page = None;
            self.table = None;
        }
    }

    /// Reads the lines of a page, or only those inside `region`, as fractions of its sides.
    pub fn read(
        &mut self,
        at: usize,
        source: PageSource,
        reader: Option<PathBuf>,
        region: Option<[f32; 4]>,
        context: &Context,
    ) {
        let Some(reader_path) = reader else {
            self.error = Some(
                "Choose the PP-OCRv6 reader ONNX file in the Settings tab before reading text"
                    .to_owned(),
            );
            return;
        };
        self.error = None;
        self.page = None;
        self.table = None;
        let (sender, receiver) = channel();
        self.reading = Some((at, receiver));
        let context = context.clone();
        thread::spawn(move || {
            let result = read_page(source, at, &reader_path, region);
            let _ = sender.send(result);
            context.request_repaint();
        });
    }

    /// Parses the lines that are there, and shows the table if they look like a contents page.
    pub fn fill(&mut self) -> bool {
        let Some(page) = &self.page else {
            self.error = Some("Read the text of this page first".to_owned());
            return false;
        };
        let parsed = parse(&page.lines);
        if parsed.entries.is_empty() {
            self.error = Some("These lines do not look like a contents page".to_owned());
            return false;
        }
        self.table = Some(Table::new(&parsed));
        self.error = None;
        true
    }
}

fn read_page(
    source: PageSource,
    at: usize,
    reader_path: &Path,
    region: Option<[f32; 4]>,
) -> Result<PageText, String> {
    let (pixels, (width, height)) = source.read(at)?;
    let image = nmanga_ocr::Image {
        pixels: &pixels,
        width,
        height,
    };
    let detector = nmanga_ocr::Detector::new().map_err(|error| error.to_string())?;
    let boxes = detector.detect(&image).map_err(|error| error.to_string())?;
    let boxes: Vec<_> = match region {
        Some([left, top, right, bottom]) => boxes
            .into_iter()
            .filter(|text_box| {
                let [x, y] = text_box.center;
                let x = x / width as f32;
                let y = y / height as f32;
                x >= left && x <= right && y >= top && y <= bottom
            })
            .collect(),
        None => boxes,
    };
    let reader = nmanga_ocr::Reader::open(reader_path).map_err(|error| error.to_string())?;
    let lines = reader
        .read_many(&image, &boxes)
        .map_err(|error| error.to_string())?;
    Ok(PageText {
        at,
        size: [width, height],
        lines: lines.into_iter().flatten().collect(),
    })
}

#[cfg(test)]
mod tests {
    use nmanga_core::config::Defaults;
    use nmanga_core::number::Number;
    use nmanga_orchestra::check_book;
    use serde_json::json;

    use super::*;

    fn entry(number: Option<&str>, title: &str, printed: Option<u32>) -> Entry {
        Entry {
            number: number.map(|n| n.parse::<Number>().unwrap()),
            title: Some(title.to_owned()),
            printed,
            notes: Vec::new(),
        }
    }

    #[test]
    fn a_table_follows_the_shifts_and_skips_unticked_rows() {
        let parsed = Parsed {
            entries: vec![
                entry(Some("1"), "First", Some(5)),
                entry(Some("2"), "Second", Some(12)),
                entry(Some("3"), "Third", None),
                entry(Some("4"), "Fourth", Some(30)),
            ],
            skipped: vec!["Afterword".to_owned()],
        };
        let mut table = Table::new(&parsed);
        assert_eq!(table.rows[0].start, Some(0));
        assert_eq!(table.rows[1].start, Some(12));
        assert_eq!(table.rows[2].start, None);
        assert_eq!(table.rows[3].start, Some(30));

        table.set_start(1, Some(20));
        assert_eq!(table.rows[1].start, Some(20));
        assert_eq!(table.rows[2].start, None);
        assert_eq!(table.rows[3].start, Some(38));
        table.set_start(2, Some(25));
        assert_eq!(table.rows[2].start, Some(25));
        table.set_start(0, Some(99));
        assert_eq!(table.rows[0].start, Some(0));

        table.rows[1].ticked = false;
        let chapters = table.chapters();
        assert_eq!(chapters.len(), 3);
        assert_eq!(
            chapters[0],
            json!({"number": 1, "title": "First", "start": 0})
        );
        assert_eq!(
            chapters[2],
            json!({"number": 4, "title": "Fourth", "start": 38})
        );
        assert_eq!(table.skipped, ["Afterword"]);

        let mut volume = facts::Object::new();
        let chapters_json: Vec<Value> = table.chapters();
        volume.insert("chapters".to_owned(), chapters_json.into());
        // A book with chapters and no mistakes from them.
        let book = json!({
            "title": "Some Manga",
            "publisher": "Some Publisher",
            "volumes": [{"number": 1, "folder": "v01", "chapters": volume["chapters"]}],
        });
        assert!(check_book(&book, &Defaults::default()).is_empty());
    }
}
