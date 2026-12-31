//! The book file: what the nodes for a release are told of each volume.
//!
//! Every mistake in it is collected, with the place in the file where it is.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use nmanga_core::config::Defaults;
use nmanga_core::naming::{BracketType, MANGA_PUBLICATION_TYPES, MangaPublication};
use nmanga_core::number::{ChapterRange, Number, Volume};
use nmanga_core::release::{Quality, QualityMapping, Release};
use nmanga_core::rename::fold;
use serde_json::{Map, Value};

use crate::graph::{read_json, unknown_keys};

/// The highest page number that a book may name, so that a typo cannot use up the memory.
const MAX_PAGE: u64 = 100_000;

pub(crate) struct Book {
    pub email: String,
    pub volumes: Vec<BookVolume>,
}

pub(crate) struct BookVolume {
    pub number: Option<Volume>,
    pub folder: PathBuf,
    pub title: String,
    pub publisher: String,
    pub credit: String,
    pub bracket: BracketType,
    pub publication: &'static MangaPublication,
    pub quality: Quality,
    pub quality_mapping: QualityMapping,
    pub revision: u32,
    pub extra: Option<String>,
    pub year: u32,
    pub oneshot: bool,
    pub chapter_c_prefix: bool,
    pub chapter_separator: String,
    /// In the order of their numbers, as names are made from them.
    pub chapters: Vec<ChapterRange>,
    /// `None` when they are not listed, which is not the same as none.
    pub spreads: Option<Vec<Vec<u32>>>,
    pub color_pages: Option<BTreeSet<u32>>,
    pub page_names: HashMap<u32, String>,
}

impl BookVolume {
    /// Such as `volume 2-3`, for messages.
    pub fn label(&self) -> String {
        match self.number {
            Some(number) => format!("volume {}", number_text(number)),
            None => format!("the volume in `{}`", self.folder_name().display()),
        }
    }

    /// What `releases` would be told.
    pub fn release(&self) -> Release<'_> {
        Release {
            title: &self.title,
            publisher: &self.publisher,
            year: self.year,
            publication: self.publication,
            ripper_credit: &self.credit,
            bracket_type: self.bracket,
            revision: Some(self.revision),
            extra_metadata: self.extra.as_deref(),
            quality: self.quality,
            quality_mapping: self.quality_mapping,
            chapter_c_prefix: self.chapter_c_prefix,
            chapter_separator: &self.chapter_separator,
        }
    }

    /// The number that names and titles have.
    pub fn named_number(&self) -> Option<Volume> {
        self.number.filter(|_| !self.oneshot)
    }

    pub fn archive_title(&self) -> String {
        self.release().archive_title(self.named_number(), None)
    }

    pub fn folder_name(&self) -> &Path {
        Path::new(self.folder.file_name().unwrap_or_default())
    }
}

/// `2`, or `2-3` for an omnibus, as `-vol` takes it.
pub(crate) fn number_text(volume: Volume) -> String {
    match volume {
        Volume::Single(number) => number.to_string(),
        Volume::Omnibus(first, last) => format!("{first}-{last}"),
    }
}

/// An object of the book and where it is.
struct Place<'a> {
    at: String,
    object: &'a Map<String, Value>,
}

impl<'a> Place<'a> {
    fn new(
        at: String,
        value: &'a Value,
        keys: &[&str],
        mistakes: &mut Vec<String>,
    ) -> Option<Self> {
        let Some(object) = value.as_object() else {
            mistakes.push(format!("{at}: it has to be an object"));
            return None;
        };
        unknown_keys(object, keys, &at, mistakes);
        Some(Self { at, object })
    }

    /// The value of `key` as `read` sees it. `None` without the key, and also with a mistake if
    /// it is not `what`.
    fn get<T>(
        &self,
        key: &str,
        what: &str,
        read: impl FnOnce(&'a Value) -> Option<T>,
        mistakes: &mut Vec<String>,
    ) -> Option<T> {
        let value = self.object.get(key)?;
        let found = read(value);
        if found.is_none() {
            mistakes.push(format!("{}: `{key}` takes {what}, not {value}", self.at));
        }
        found
    }

    fn need(&self, key: &str, mistakes: &mut Vec<String>) {
        if !self.object.contains_key(key) {
            mistakes.push(format!("{}: it needs `{key}`", self.at));
        }
    }

    fn text(&self, key: &str, mistakes: &mut Vec<String>) -> Option<String> {
        let read = |value: &'a Value| {
            value
                .as_str()
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        self.get(key, "a text", read, mistakes)
    }
}

fn number(value: &Value) -> Option<Number> {
    match value {
        // As written, so that `1.10` stays `1.10`, which needs `arbitrary_precision`.
        Value::Number(number) => number.to_string().parse().ok(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn volume_number(value: &Value) -> Option<Volume> {
    match value {
        Value::Array(range) => match &range[..] {
            [first, last] => {
                let (first, last) = (number(first)?, number(last)?);
                (first < last).then_some(Volume::Omnibus(first, last))
            }
            _ => None,
        },
        other => number(other).map(Volume::Single),
    }
}

fn page(value: &Value) -> Option<u32> {
    let page = value.as_u64().filter(|page| *page <= MAX_PAGE)?;
    u32::try_from(page).ok()
}

fn pages(value: &Value) -> Option<Vec<u32>> {
    value.as_array()?.iter().map(page).collect()
}

fn bracket(value: &Value) -> Option<BracketType> {
    match value.as_str()?.to_ascii_lowercase().as_str() {
        "square" => Some(BracketType::Square),
        "round" => Some(BracketType::Round),
        "curly" => Some(BracketType::Curly),
        _ => None,
    }
}

fn publication(value: &Value) -> Option<&'static MangaPublication> {
    let name = value.as_str()?;
    MANGA_PUBLICATION_TYPES
        .iter()
        .find(|kind| kind.name.eq_ignore_ascii_case(name))
}

fn quality(value: &Value) -> Option<Quality> {
    match value.as_str()?.to_ascii_lowercase().as_str() {
        "auto" => Some(Quality::Auto),
        "lq" => Some(Quality::Low),
        "hq" => Some(Quality::High),
        _ => None,
    }
}

/// What every volume has unless it says otherwise.
struct Common {
    title: String,
    publisher: String,
    credit: String,
    bracket: BracketType,
}

/// Reads the book at `path`, adding what is wrong with it to `mistakes`.
pub(crate) fn read(
    path: &Path,
    current: &Path,
    defaults: &Defaults,
    year: u32,
    mistakes: &mut Vec<String>,
) -> Book {
    let value = fs::read(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))
        .and_then(|text| {
            read_json(&text).map_err(|error| format!("{} is not JSON: {error}", path.display()))
        });
    let base = current.join(path);
    let base = base.parent().unwrap_or(current);
    match value {
        Ok(value) => read_value(&value, base, defaults, year, mistakes),
        Err(error) => {
            mistakes.push(format!("the book: {error}"));
            Book {
                email: defaults.ripper_email.clone(),
                volumes: Vec::new(),
            }
        }
    }
}

/// What is wrong with a book, each with its place in it, such as `volume 2, chapter 3`. No folder has to
/// exist.
pub fn check_book(book: &Value, defaults: &Defaults) -> Vec<String> {
    let mut mistakes = Vec::new();
    // Neither changes what is a mistake.
    read_value(book, Path::new(""), defaults, 1, &mut mistakes);
    mistakes
}

/// The folders count from `base`.
fn read_value(
    value: &Value,
    base: &Path,
    defaults: &Defaults,
    year: u32,
    mistakes: &mut Vec<String>,
) -> Book {
    let mut book = Book {
        email: defaults.ripper_email.clone(),
        volumes: Vec::new(),
    };
    let keys = [
        "title",
        "publisher",
        "credit",
        "email",
        "bracket",
        "volumes",
    ];
    let Some(top) = Place::new("the book".into(), value, &keys, mistakes) else {
        return book;
    };
    for key in ["title", "publisher", "volumes"] {
        top.need(key, mistakes);
    }
    let default_bracket = bracket(&Value::from(defaults.bracket_type.as_str()));
    let common = Common {
        title: top.text("title", mistakes).unwrap_or_default(),
        publisher: top.text("publisher", mistakes).unwrap_or_default(),
        credit: top
            .text("credit", mistakes)
            .unwrap_or_else(|| defaults.ripper_credit.clone()),
        bracket: top
            .get("bracket", "`square`, `round` or `curly`", bracket, mistakes)
            .or(default_bracket)
            .unwrap_or(BracketType::Round),
    };
    // It may be empty, to leave it out.
    let email = |value: &Value| value.as_str().map(str::to_owned);
    if let Some(email) = top.get("email", "a text", email, mistakes) {
        book.email = email;
    }
    let list = |value: &Value| value.as_array().filter(|list| !list.is_empty()).cloned();
    let volumes = top
        .get("volumes", "a list of volumes", list, mistakes)
        .unwrap_or_default();

    let mut folders = HashMap::new();
    let mut numbers = HashMap::new();
    for (at, value) in volumes.iter().enumerate() {
        let at = at + 1;
        let Some(volume) = volume(at, value, &common, base, defaults, year, mistakes) else {
            continue;
        };
        if value.get("folder").is_some() {
            let folder = fold(&volume.folder.to_string_lossy());
            if let Some(first) = folders.insert(folder, at) {
                mistakes.push(format!(
                    "volume {at}: it has the same `folder` as volume {first}"
                ));
            }
        }
        if let Some(number) = volume.number
            && let Some(first) = numbers.insert(number, at)
        {
            mistakes.push(format!(
                "volume {at}: it has the same `number` as volume {first}"
            ));
        }
        // One without a folder was told of, and has nothing to look at.
        if !volume.folder.as_os_str().is_empty() {
            book.volumes.push(volume);
        }
    }
    book
}

fn volume(
    at: usize,
    value: &Value,
    common: &Common,
    base: &Path,
    defaults: &Defaults,
    year: u32,
    mistakes: &mut Vec<String>,
) -> Option<BookVolume> {
    let keys = [
        "number",
        "folder",
        "title",
        "year",
        "publication",
        "quality",
        "revision",
        "extra",
        "oneshot",
        "chapters",
        "spreads",
        "color_pages",
        "page_names",
    ];
    let place = Place::new(format!("volume {at}"), value, &keys, mistakes)?;
    let oneshot = place
        .get("oneshot", "`true` or `false`", Value::as_bool, mistakes)
        .unwrap_or(false);
    place.need("folder", mistakes);
    if !oneshot {
        place.need("number", mistakes);
    }
    let folder = place
        .text("folder", mistakes)
        .map(|folder| base.join(folder));
    if let Some(folder) = &folder
        && folder.file_name().is_none()
    {
        mistakes.push(format!("volume {at}: `folder` has to name a folder"));
    }
    let number = place.get(
        "number",
        "a number such as 1 or \"1.10\", or an omnibus such as [1, 2]",
        volume_number,
        mistakes,
    );
    let count = |value: &Value| {
        let number = value.as_u64().filter(|number| *number >= 1)?;
        u32::try_from(number).ok()
    };
    let default_publication = publication(&Value::from(defaults.release_publication_type.as_str()));
    let chapters = chapters(at, &place, mistakes);
    let spreads = spreads(&place, mistakes);
    let color_pages = place
        .get("color_pages", "a list of page numbers", pages, mistakes)
        .map(|pages| pages.into_iter().collect());
    let page_names = page_names(&place, mistakes);
    Some(BookVolume {
        number,
        folder: folder.unwrap_or_default(),
        title: place
            .text("title", mistakes)
            .unwrap_or_else(|| common.title.clone()),
        publisher: common.publisher.clone(),
        credit: common.credit.clone(),
        bracket: common.bracket,
        publication: place
            .get(
                "publication",
                "a publication type such as `digital`",
                publication,
                mistakes,
            )
            .or(default_publication)
            .unwrap_or(&MANGA_PUBLICATION_TYPES[0]),
        quality: place
            .get("quality", "`auto`, `LQ` or `HQ`", quality, mistakes)
            .unwrap_or_default(),
        quality_mapping: QualityMapping {
            lq: defaults.lq_threshold as usize,
            hq: defaults.hq_threshold as usize,
        },
        revision: place
            .get("revision", "a whole number from 1", count, mistakes)
            .unwrap_or(1),
        extra: place.text("extra", mistakes),
        year: place.get("year", "a year", count, mistakes).unwrap_or(year),
        oneshot,
        chapter_c_prefix: defaults.chapter_add_c_prefix,
        chapter_separator: defaults.chapter_special_tag.clone(),
        chapters,
        spreads,
        color_pages,
        page_names,
    })
}

fn chapters(volume: usize, place: &Place, mistakes: &mut Vec<String>) -> Vec<ChapterRange> {
    let list = place
        .get("chapters", "a list of chapters", Value::as_array, mistakes)
        .map_or(&[][..], Vec::as_slice);
    // The number, title and first page of each.
    let mut found: Vec<(Number, Option<String>, u32, Option<Volume>)> = Vec::new();
    let mut numbers = BTreeSet::new();
    for (at, value) in list.iter().enumerate() {
        let at = format!("volume {volume}, chapter {}", at + 1);
        let keys = ["number", "title", "start", "volume"];
        let Some(chapter) = Place::new(at, value, &keys, mistakes) else {
            continue;
        };
        chapter.need("number", mistakes);
        chapter.need("start", mistakes);
        let what = "a number such as 1, 1.5 or \"1.10\"";
        let number = chapter.get("number", what, number, mistakes);
        let title = chapter.text("title", mistakes);
        let volume = chapter.get(
            "volume",
            "a number such as 1 or \"1.10\", or an omnibus such as [1, 2]",
            volume_number,
            mistakes,
        );
        let what = "a page number from 0 to 100000";
        let start = chapter.get("start", what, page, mistakes);
        let (Some(number), Some(start)) = (number, start) else {
            continue;
        };
        if !numbers.insert(number) {
            mistakes.push(format!(
                "{}: there is a chapter {number} already",
                chapter.at
            ));
        }
        if let Some((before, _, first, _)) = found.last()
            && start <= *first
        {
            mistakes.push(format!(
                "{}: it starts on page {start}, which is not after page {first} of chapter \
                 {before}",
                chapter.at
            ));
        }
        found.push((number, title, start, volume));
    }
    let ends: Vec<Option<u32>> = found
        .iter()
        .skip(1)
        .map(|(.., start, _)| Some(*start))
        .chain([None])
        .collect();
    let mut chapters: Vec<ChapterRange> = found
        .into_iter()
        .zip(ends)
        .map(|((number, name, start, volume), next)| ChapterRange {
            number,
            name,
            // Only the first page of the last one, which goes on to the end.
            pages: match next {
                Some(next) => (start..next).collect(),
                None => vec![start],
            },
            is_single: next.is_none(),
            volume,
        })
        .collect();
    chapters.sort_by_key(|chapter| chapter.number);
    chapters
}

/// A spread is a list of pages that follow each other, as for `spreads join`.
fn spreads(place: &Place, mistakes: &mut Vec<String>) -> Option<Vec<Vec<u32>>> {
    let what = "a list of spreads, such as [[4, 5]]";
    let read = |value: &Value| value.as_array()?.iter().map(pages).collect();
    let mut spreads: Vec<Vec<u32>> = place.get("spreads", what, read, mistakes)?;
    let mut seen = BTreeSet::new();
    for spread in &mut spreads {
        spread.sort_unstable();
        if spread.len() < 2 || spread.windows(2).any(|pair| pair[0].abs_diff(pair[1]) > 1) {
            mistakes.push(format!(
                "{}: a spread has two or more pages that follow each other, not {spread:?}",
                place.at
            ));
        }
        for &page in spread.iter() {
            if !seen.insert(page) {
                mistakes.push(format!("{}: page {page} is in `spreads` twice", place.at));
            }
        }
    }
    Some(spreads)
}

fn page_names(place: &Place, mistakes: &mut Vec<String>) -> HashMap<u32, String> {
    let what = "names with lists of pages, such as {\"Cover\": [0]}";
    let read = |value: &Value| {
        let names = value.as_object()?;
        names
            .iter()
            .map(|(name, value)| Some((name.clone(), pages(value)?)))
            .collect::<Option<Vec<_>>>()
    };
    let mut found = HashMap::new();
    for (name, pages) in place
        .get("page_names", what, read, mistakes)
        .unwrap_or_default()
    {
        for page in pages {
            if let Some(other) = found.insert(page, name.clone()) {
                mistakes.push(format!(
                    "{}: page {page} has two names in `page_names`, `{other}` and `{name}`",
                    place.at
                ));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use nmanga_core::config::Defaults;
    use nmanga_core::number::Volume;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_chapter_can_have_its_own_volume() {
        let book = json!({
            "title": "Some Manga",
            "publisher": "Some Publisher",
            "volumes": [{
                "number": [1, 2],
                "folder": "v01-02",
                "chapters": [
                    {"number": 1, "start": 0, "volume": [2, 3]},
                    {"number": 2, "start": 10, "volume": "2"},
                    {"number": 3, "start": 20},
                ],
            }],
        });
        let mut mistakes = Vec::new();
        let parsed = read_value(
            &book,
            Path::new(""),
            &Defaults::default(),
            2026,
            &mut mistakes,
        );
        assert!(mistakes.is_empty(), "{mistakes:?}");
        let chapters = &parsed.volumes[0].chapters;
        assert_eq!(
            chapters[0].volume,
            Some(Volume::Omnibus("2".parse().unwrap(), "3".parse().unwrap()))
        );
        assert_eq!(
            chapters[1].volume,
            Some(Volume::Single("2".parse().unwrap()))
        );
        assert_eq!(chapters[2].volume, None);
    }

    #[test]
    fn a_bad_chapter_volume_is_told() {
        let book = json!({
            "title": "Some Manga",
            "publisher": "Some Publisher",
            "volumes": [{
                "number": 1,
                "folder": "v01",
                "chapters": [{"number": 1, "start": 0, "volume": "two"}],
            }],
        });
        let mistakes = check_book(&book, &Defaults::default());
        assert!(
            mistakes
                .iter()
                .any(|text| text.contains("volume 1, chapter 1") && text.contains("`volume`")),
            "{mistakes:?}"
        );
    }
}
