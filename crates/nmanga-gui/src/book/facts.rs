//! What a book file says, without anything of the window.
//!
//! It stays the JSON that it is, so that nothing in a file is lost, also what is wrong in it.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use nmanga_core::chapters::SourcePage;
use nmanga_core::number::{Number as BookNumber, Volume, format_page_numbers, parse_ch_ranges};
use serde_json::{Map, Number, Value};

use crate::pages::Facts;
use crate::workflow::on_one_line;

pub type Object = Map<String, Value>;
/// How a field is read.
pub type Read = fn(&str) -> Value;

/// What stands in the field of a value.
pub fn text_of(value: Option<&Value>) -> String {
    match value {
        None => String::new(),
        Some(Value::String(text)) => text.clone(),
        // An omnibus.
        Some(Value::Array(list)) if list.len() == 2 => {
            format!("{}-{}", text_of(list.first()), text_of(list.last()))
        }
        Some(other) => on_one_line(other),
    }
}

pub fn text(text: &str) -> Value {
    text.into()
}

/// A number as it is typed, so that `1.10` stays that. Anything else stays a text, and is a mistake of
/// the book then.
pub fn number(text: &str) -> Value {
    let number = serde_json::from_str::<Number>(text);
    number.map_or_else(|_| text.into(), Value::Number)
}

/// The same for a volume, which can be an omnibus such as `1-2`.
pub fn volume_number(text: &str) -> Value {
    let pair = text.split_once('-');
    let pair = pair.map(|(first, last)| [number(first), number(last)]);
    match pair {
        Some(pair) if pair.iter().all(Value::is_number) => pair.to_vec().into(),
        _ => number(text),
    }
}

/// Without a text the key goes too.
pub fn set(object: &mut Object, key: &str, text: &str, value: Read) {
    match text.is_empty() {
        true => drop(object.shift_remove(key)),
        false => drop(object.insert(key.to_owned(), value(text))),
    }
}

fn page(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok()
}

/// Whatever is no page is left out.
fn pages(value: &Value) -> Vec<u32> {
    let list = value.as_array().into_iter().flatten();
    list.filter_map(page).collect()
}

fn list<'a>(object: &'a Object, key: &str) -> &'a [Value] {
    let list = object.get(key).and_then(Value::as_array);
    list.map_or(&[], Vec::as_slice)
}

/// The list at `key`, which is made if there is none.
pub fn list_mut<'a>(object: &'a mut Object, key: &str) -> &'a mut Vec<Value> {
    let value = object.entry(key).or_insert(Value::Null);
    if !value.is_array() {
        *value = Value::Array(Vec::new());
    }
    match value {
        Value::Array(list) => list,
        _ => unreachable!("it was made one"),
    }
}

pub fn volumes(book: &Object) -> &[Value] {
    list(book, "volumes")
}

pub fn volume_mut(book: &mut Object, at: usize) -> Option<&mut Object> {
    let volumes = book.get_mut("volumes")?.as_array_mut()?;
    volumes.get_mut(at)?.as_object_mut()
}

/// The pages on an image.
pub fn numbers(page: &SourcePage) -> impl Iterator<Item = u32> + use<> {
    page.page.first..=page.page.last.unwrap_or(page.page.first)
}

/// What a volume says of its pages.
#[derive(Default)]
pub struct Marks {
    /// The number and the first page of each chapter.
    chapters: Vec<(String, Option<u32>)>,
    pub colors: BTreeSet<u32>,
    pub spreads: Vec<Vec<u32>>,
    pub names: Vec<(String, Vec<u32>)>,
}

impl Marks {
    pub fn new(volume: &Object) -> Self {
        let chapters = list(volume, "chapters").iter();
        let chapters = chapters.map(|chapter| {
            let start = chapter.get("start").and_then(page);
            (text_of(chapter.get("number")), start)
        });
        let names = volume.get("page_names").and_then(Value::as_object);
        let names = names.into_iter().flatten();
        Self {
            chapters: chapters.collect(),
            colors: volume
                .get("color_pages")
                .map_or_else(Vec::new, pages)
                .into_iter()
                .collect(),
            spreads: list(volume, "spreads").iter().map(pages).collect(),
            names: names.map(|(name, on)| (name.clone(), pages(on))).collect(),
        }
    }

    /// The chapter that starts last before this page or on it.
    fn chapter_of(&self, page: u32) -> Option<usize> {
        let chapters = self.chapters.iter().enumerate();
        let started = chapters.filter_map(|(at, (_, start))| Some((start.as_ref()?, at)));
        let started = started.filter(|(start, _)| **start <= page);
        started.max().map(|(_, at)| at)
    }

    pub fn starts_chapter(&self, page: u32) -> bool {
        self.chapters.iter().any(|(_, start)| *start == Some(page))
    }

    pub fn has_spread(&self, pages: &[u32]) -> bool {
        self.spreads.iter().any(|spread| spread == pages)
    }

    pub fn facts(&self, page: &SourcePage) -> Facts<'_> {
        let chapter = self.chapter_of(page.page.first);
        let on = |pages: &[u32]| numbers(page).any(|number| pages.contains(&number));
        let mut tags = Vec::new();
        let names = self.names.iter().filter(|(_, pages)| on(pages));
        tags.extend(names.map(|(name, _)| name.clone()));
        if numbers(page).any(|number| self.colors.contains(&number)) {
            tags.push("Color".to_owned());
        }
        let spreads = self.spreads.iter().filter(|spread| on(spread));
        tags.extend(spreads.map(|spread| format!("Spread {}", pages_text(spread.iter().copied()))));
        Facts {
            chapter: chapter.map(|at| (at, &*self.chapters[at].0)),
            tags,
        }
    }
}

/// Lets a chapter start on this page, between those before and after it.
pub fn start_chapter(volume: &mut Object, page: u32) {
    let marks = Marks::new(volume);
    let after = |(_, start): &(String, Option<u32>)| start.is_some_and(|start| start > page);
    let at = marks.chapters.iter().position(after);
    let at = at.unwrap_or(marks.chapters.len());
    let taken: BTreeSet<BookNumber> = marks
        .chapters
        .iter()
        .filter_map(|(number, _)| number.parse().ok())
        .collect();
    let next = |number: BookNumber| number.whole().saturating_add(1);
    let before = at.checked_sub(1).map(|at| marks.chapters[at].0.parse());
    let number = match before {
        Some(Ok(before)) => next(before),
        _ => 1,
    };
    let is_free = number
        .to_string()
        .parse()
        .is_ok_and(|number| !taken.contains(&number));
    let number = match (is_free, taken.last()) {
        (false, Some(highest)) => next(*highest),
        _ => number,
    };
    let mut chapter = Object::new();
    chapter.insert("number".to_owned(), number.into());
    chapter.insert("start".to_owned(), page.into());
    list_mut(volume, "chapters").insert(at, chapter.into());
}

/// Without any left, the volume says nothing of them again.
fn set_list(volume: &mut Object, key: &str, list: Vec<Value>) {
    match list.is_empty() {
        true => drop(volume.shift_remove(key)),
        false => drop(volume.insert(key.to_owned(), list.into())),
    }
}

pub fn set_color(volume: &mut Object, pages: &[u32], is_color: bool) {
    let mut colors = Marks::new(volume).colors;
    for page in pages {
        match is_color {
            true => colors.insert(*page),
            false => colors.remove(page),
        };
    }
    set_list(
        volume,
        "color_pages",
        colors.into_iter().map(Value::from).collect(),
    );
}

/// Whether these can be a spread.
pub fn follow_each_other(pages: &[u32]) -> bool {
    pages.len() > 1 && pages.windows(2).all(|pair| pair[0] + 1 == pair[1])
}

/// Makes these pages a spread, or none. They leave the spreads that they were in.
pub fn set_spread(volume: &mut Object, pages: &[u32], is_spread: bool) {
    let mut spreads = Marks::new(volume).spreads;
    spreads.retain(|spread| !spread.iter().any(|page| pages.contains(page)));
    if is_spread {
        spreads.push(pages.to_vec());
    }
    spreads.sort();
    let spreads = spreads.into_iter().map(Value::from).collect();
    set_list(volume, "spreads", spreads);
}

/// Gives these pages a name instead of the one that they had, if any.
pub fn set_name(volume: &mut Object, pages: &[u32], name: &str) {
    let mut names = Marks::new(volume).names;
    for (_, named) in &mut names {
        named.retain(|page| !pages.contains(page));
    }
    match names.iter_mut().find(|(known, _)| known == name) {
        Some((_, named)) => {
            named.extend(pages);
            named.sort_unstable();
        }
        None => names.push((name.to_owned(), pages.to_vec())),
    }
    names.retain(|(_, named)| !named.is_empty());
    let names = names.into_iter().map(|(name, pages)| (name, pages.into()));
    volume.insert("page_names".to_owned(), Value::Object(names.collect()));
}

pub fn remove_name(volume: &mut Object, name: &str) {
    if let Some(names) = volume.get_mut("page_names").and_then(Value::as_object_mut) {
        names.shift_remove(name);
        if names.is_empty() {
            volume.shift_remove("page_names");
        }
    }
}

pub fn pages_text(pages: impl IntoIterator<Item = u32>) -> String {
    format_page_numbers(pages, None)
}

pub fn spreads_text(spreads: &[Vec<u32>]) -> String {
    let spreads: Vec<String> = spreads
        .iter()
        .map(|spread| pages_text(spread.iter().copied()))
        .collect();
    spreads.join(", ")
}

/// Reads `4-5, 10-12`.
pub fn read_spreads(text: &str) -> Result<Value, String> {
    let read = |part: &str| {
        let (pages, _) = parse_ch_ranges(part).map_err(|error| error.to_string())?;
        match follow_each_other(&pages) {
            true => Ok(pages),
            false => Err(format!("{:?} is not like 4-5", part.trim())),
        }
    };
    let spreads: Vec<Vec<u32>> = text.split(',').map(read).collect::<Result<_, _>>()?;
    Ok(spreads.into())
}

/// Reads `0-3, 8`.
pub fn read_pages(text: &str) -> Result<Value, String> {
    let (pages, _) = parse_ch_ranges(text).map_err(|error| error.to_string())?;
    let pages: BTreeSet<u32> = pages.into_iter().collect();
    Ok(pages.into_iter().collect::<Vec<_>>().into())
}

/// The folder as a book in `base` has it.
fn relative(folder: &Path, base: Option<&Path>) -> String {
    let inside = base.and_then(|base| folder.strip_prefix(base).ok());
    match inside.filter(|inside| !inside.as_os_str().is_empty()) {
        // The same on every system.
        Some(inside) => {
            let parts = inside.iter().map(|part| part.to_string_lossy());
            parts.collect::<Vec<_>>().join("/")
        }
        None => folder.display().to_string(),
    }
}

/// Lets the folders count from another one. The book was in `old`, if it had a file.
pub fn move_book(book: &mut Object, old: Option<&Path>, new: &Path) {
    for volume in list_mut(book, "volumes") {
        let folder = volume.get_mut("folder");
        if let Some(Value::String(folder)) = folder
            && !folder.is_empty()
        {
            let whole = old.unwrap_or(Path::new("")).join(&*folder);
            *folder = relative(&whole, Some(new));
        }
    }
}

/// Adds a volume. Its number is the one at the end of the name, such as `Some Manga v01`, or else the
/// next one.
pub fn add_volume(book: &mut Object, folder: &Path, base: Option<&Path>) {
    let taken: HashSet<Volume> = volumes(book)
        .iter()
        .filter_map(|volume| text_of(volume.get("number")).parse().ok())
        .collect();
    let name = match folder.is_dir() {
        true => folder.file_name(),
        false => folder.file_stem(),
    };
    let name = name.unwrap_or_default().to_string_lossy();
    let last = name.split_whitespace().next_back().unwrap_or_default();
    let last = last.trim_start_matches(|c: char| !c.is_ascii_digit());
    let named = last.parse().ok().filter(|number| !taken.contains(number));
    let number = match named {
        Some(Volume::Single(number)) => number.to_string(),
        Some(Volume::Omnibus(first, last)) => format!("{first}-{last}"),
        None => {
            let highest = taken.iter().map(|volume| match volume {
                Volume::Single(number) | Volume::Omnibus(_, number) => number.whole(),
            });
            let next = highest.max().map_or(1, |highest| highest.saturating_add(1));
            next.to_string()
        }
    };
    let mut volume = Object::new();
    volume.insert("number".to_owned(), volume_number(&number));
    volume.insert("folder".to_owned(), relative(folder, base).into());
    list_mut(book, "volumes").push(volume.into());
}

/// Whether a file is a book, and not a workflow.
pub fn is_book(file: &Value) -> bool {
    file.get("volumes").is_some()
}

/// Whether it has nothing that could not be shown.
pub fn can_show(file: &Value) -> bool {
    let volumes = file.get("volumes").map(Value::as_array);
    let is_list = |volumes: &Vec<Value>| volumes.iter().all(Value::is_object);
    file.is_object() && volumes.is_none_or(|volumes| volumes.is_some_and(is_list))
}

/// As much as fits is on one line.
const WIDTH: usize = 96;

/// The text of a file, with a line for each fact and chapter.
pub fn to_text(book: &Value) -> String {
    let mut text = String::new();
    write(&mut text, book, 0);
    text.push('\n');
    text
}

/// The book, its volumes and each of them always have more than one line.
const OPEN: usize = 3;

fn write(out: &mut String, value: &Value, depth: usize) {
    let line = on_one_line(value);
    let fits = line.len() + depth * 2 <= WIDTH;
    let parts: Vec<(Option<&String>, &Value)> = match value {
        Value::Object(object) => object
            .iter()
            .map(|(key, value)| (Some(key), value))
            .collect(),
        Value::Array(list) => list.iter().map(|value| (None, value)).collect(),
        _ => Vec::new(),
    };
    let is_open = depth < OPEN && parts.iter().any(|(_, value)| !value.is_number());
    if parts.is_empty() || (fits && !is_open) {
        return out.push_str(&line);
    }
    let (start, end) = if value.is_object() {
        ('{', '}')
    } else {
        ('[', ']')
    };
    out.push(start);
    for (at, (key, value)) in parts.into_iter().enumerate() {
        out.push_str(if at == 0 { "\n" } else { ",\n" });
        out.push_str(&"  ".repeat(depth + 1));
        if let Some(key) = key {
            out.push_str(&format!("{}: ", Value::from(key.as_str())));
        }
        write(out, value, depth + 1);
    }
    out.push_str(&format!("\n{}{end}", "  ".repeat(depth)));
}

#[cfg(test)]
mod tests {
    use nmanga_core::chapters::PageSpan;
    use nmanga_core::config::Defaults;
    use nmanga_orchestra::check_book;
    use serde_json::json;

    use super::*;

    fn object(value: Value) -> Object {
        value.as_object().unwrap().clone()
    }

    fn image(first: u32, last: Option<u32>) -> SourcePage {
        SourcePage {
            index: 0,
            file_name: String::new(),
            page: PageSpan { first, last },
        }
    }

    #[test]
    fn the_book_of_the_guide_stays_what_it_is() {
        let guide = include_str!("../../../../docs/orchestra.md").replace("\r\n", "\n");
        let blocks = guide.split("```json\n").skip(1);
        let blocks = blocks.filter_map(|block| block.split("```").next());
        let books: Vec<(&str, Value)> = blocks
            .filter_map(|text| Some((text, serde_json::from_str(text).ok()?)))
            .filter(|(_, file)| is_book(file))
            .collect();
        assert!(!books.is_empty());
        for (text, book) in books {
            assert!(can_show(&book));
            assert_eq!(to_text(&book), text);
            assert!(check_book(&book, &Defaults::default()).is_empty());
        }
    }

    #[test]
    fn numbers_are_read_as_they_are_typed() {
        for (text, value) in [
            ("1", json!(1)),
            ("1-2", json!([1, 2])),
            ("1.", json!("1.")),
            ("1-", json!("1-")),
            ("one", json!("one")),
        ] {
            assert_eq!(volume_number(text), value);
            assert_eq!(text_of(Some(&value)), text);
        }
        assert_eq!(number("1.10").to_string(), "1.10");
        assert_eq!(text_of(Some(&volume_number("1.10-2"))), "1.10-2");
    }

    #[test]
    fn chapters_start_between_others() {
        let mut volume = Object::new();
        for page in [0, 40, 20] {
            start_chapter(&mut volume, page);
        }
        // Between 1 and 2 there is no number left.
        assert_eq!(
            volume["chapters"],
            json!([
                {"number": 1, "start": 0},
                {"number": 3, "start": 20},
                {"number": 2, "start": 40},
            ])
        );
        let marks = Marks::new(&volume);
        let chapter = |page| marks.facts(&image(page, None)).chapter;
        assert_eq!(chapter(0), Some((0, "1")));
        assert_eq!(chapter(39), Some((1, "3")));
        assert_eq!(chapter(400), Some((2, "2")));
        assert!(marks.starts_chapter(20) && !marks.starts_chapter(21));

        let mut later = object(json!({"chapters": [{"number": "1.5", "start": 5}]}));
        start_chapter(&mut later, 9);
        assert_eq!(later["chapters"][1]["number"], 2);
        let marks = Marks::new(&later);
        assert_eq!(marks.facts(&image(4, None)).chapter, None);
    }

    #[test]
    fn pages_are_marked_and_that_is_taken_back() {
        let mut volume = Object::new();
        set_color(&mut volume, &[3, 0, 1], true);
        assert_eq!(volume["color_pages"], json!([0, 1, 3]));
        set_spread(&mut volume, &[6, 7], true);
        set_spread(&mut volume, &[4, 5, 6], true);
        assert_eq!(volume["spreads"], json!([[4, 5, 6]]));
        set_name(&mut volume, &[0, 1], "Cover");
        set_name(&mut volume, &[1], "ToC");
        assert_eq!(volume["page_names"], json!({"Cover": [0], "ToC": [1]}));

        let marks = Marks::new(&volume);
        assert_eq!(marks.facts(&image(0, None)).tags, ["Cover", "Color"]);
        assert_eq!(
            marks.facts(&image(3, Some(4))).tags,
            ["Color", "Spread 004-006"]
        );

        set_color(&mut volume, &[0, 1, 3], false);
        set_spread(&mut volume, &[5], false);
        assert!(!volume.contains_key("color_pages") && !volume.contains_key("spreads"));
    }

    #[test]
    fn lists_are_typed() {
        assert_eq!(
            read_spreads("4-5, 10-12").unwrap(),
            json!([[4, 5], [10, 11, 12]])
        );
        assert_eq!(read_pages("8, 0-2").unwrap(), json!([0, 1, 2, 8]));
        for wrong in ["4", "4-5,", "4-5-6", "5-4", "x"] {
            assert!(read_spreads(wrong).is_err(), "{wrong}");
        }
        assert!(read_pages("1,").is_err());
        assert_eq!(
            spreads_text(&[vec![4, 5], vec![10, 11]]),
            "004-005, 010-011"
        );
    }

    #[test]
    fn volumes_get_a_number_and_move_with_the_book() {
        let mut book = Object::new();
        let base = Path::new("/manga");
        for folder in [
            "/manga/Some Manga v02",
            "/manga/more/v03-04.cbz",
            "/manga/Extras",
            "/other/v02",
        ] {
            add_volume(&mut book, Path::new(folder), Some(base));
        }
        let texts = |book: &Object, key: &str| -> Vec<String> {
            let volumes = volumes(book).iter();
            volumes.map(|volume| text_of(volume.get(key))).collect()
        };
        assert_eq!(texts(&book, "number"), ["2", "3-4", "5", "6"]);
        let folders = ["Some Manga v02", "more/v03-04.cbz", "Extras"];
        assert_eq!(texts(&book, "folder")[..3], folders);

        move_book(&mut book, Some(base), Path::new("/manga/more"));
        assert_eq!(texts(&book, "folder")[1], "v03-04.cbz");
        let first = Path::new(&texts(&book, "folder")[0]).to_path_buf();
        assert_eq!(first, base.join("Some Manga v02"));
    }

    #[test]
    fn what_cannot_be_shown() {
        for file in [json!([]), json!({"volumes": 1}), json!({"volumes": [1]})] {
            assert!(!can_show(&file), "{file}");
        }
        assert!(can_show(&json!({"title": 1})));
    }
}
