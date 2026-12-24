//! The chapters that a volume is split into while they are typed in, without anything of the window.

use std::collections::BTreeSet;
use std::slice;

use nmanga_core::chapters::{
    RangeCoverage, SourcePage, find_chapter_for_page, validate_source_coverage,
};
use nmanga_core::number::{ChapterRange, Number, format_page_numbers, parse_ch_ranges};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Number,
    Pages,
    Volume,
}

/// A chapter as it is typed in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Row {
    pub number: String,
    pub title: String,
    pub pages: String,
    pub volume: String,
}

impl Row {
    fn new(number: String, pages: impl IntoIterator<Item = u32>) -> Self {
        Self {
            number,
            pages: pages_text(pages),
            ..Self::default()
        }
    }

    fn chapter(&self) -> Result<ChapterRange, (Column, String)> {
        let number = self.number.parse().map_err(mistake(Column::Number))?;
        let (pages, is_single) = parse_ch_ranges(&self.pages).map_err(mistake(Column::Pages))?;
        let volume = match self.volume.trim() {
            "" => None,
            volume => Some(volume.parse().map_err(mistake(Column::Volume))?),
        };
        let title = self.title.trim();
        Ok(ChapterRange {
            number,
            name: (!title.is_empty()).then(|| title.to_owned()),
            pages,
            is_single,
            volume,
        })
    }
}

fn mistake<E: ToString>(column: Column) -> impl Fn(E) -> (Column, String) {
    move |error| (column, error.to_string())
}

/// Pages in the form that a row takes.
fn pages_text(pages: impl IntoIterator<Item = u32>) -> String {
    let text = format_page_numbers(pages, None);
    // A page alone would be read as from there to the end.
    match text.contains(['-', ',']) || text.is_empty() {
        true => text,
        false => format!("{text}-{text}"),
    }
}

fn numbers(page: &SourcePage) -> impl Iterator<Item = u32> {
    page.page.first..=page.page.last.unwrap_or(page.page.first)
}

/// `003`, or `003-004` for a spread.
pub fn page_label(page: &SourcePage) -> String {
    format_page_numbers(numbers(page), None)
}

/// The rows, and what follows from them.
#[derive(Default)]
pub struct Plan {
    pub rows: Vec<Row>,
    /// Of the rows without a mistake.
    pub chapters: Vec<ChapterRange>,
    /// What is wrong with each row.
    pub mistakes: Vec<Option<(Column, String)>>,
    /// The row that each image goes to.
    pub owners: Vec<Option<usize>>,
    pub coverage: RangeCoverage,
}

impl Plan {
    /// Has to be called after a change of `rows` or of the pages.
    pub fn update(&mut self, pages: &[SourcePage]) {
        self.chapters.clear();
        self.mistakes.clear();
        let mut places = Vec::new();
        for (at, row) in self.rows.iter().enumerate() {
            match row.chapter() {
                Ok(chapter) => {
                    self.chapters.push(chapter);
                    self.mistakes.push(None);
                    places.push(at);
                }
                Err(mistake) => self.mistakes.push(Some(mistake)),
            }
        }
        let has = |chapter: &ChapterRange, page: u32| {
            find_chapter_for_page(slice::from_ref(chapter), page).is_some()
        };
        let owner = |page: &SourcePage| {
            let mut chapters = self.chapters.iter();
            let chapter = chapters.position(|chapter| has(chapter, page.page.first))?;
            Some(places[chapter])
        };
        self.owners = pages.iter().map(owner).collect();
        self.coverage = validate_source_coverage(&self.chapters, pages);
    }

    pub fn is_ready(&self) -> bool {
        !self.rows.is_empty() && self.mistakes.iter().all(Option::is_none)
    }

    /// One more than the highest chapter.
    fn next_number(&self) -> String {
        let numbers = self.rows.iter().filter_map(|row| row.number.parse().ok());
        match numbers.max() {
            Some(highest) => Number::whole(highest).saturating_add(1).to_string(),
            None => "1".to_owned(),
        }
    }

    /// Adds a chapter with these images.
    pub fn add<'a>(&mut self, images: impl IntoIterator<Item = &'a SourcePage>) {
        let number = self.next_number();
        self.rows
            .push(Row::new(number, images.into_iter().flat_map(numbers)));
    }

    /// Adds a chapter with the first images that have none, up to the next one that does.
    pub fn add_next(&mut self, pages: &[SourcePage]) {
        let free = pages.iter().zip(self.owners.clone());
        let free = free.skip_while(|(_, owner)| owner.is_some());
        let free = free.take_while(|(_, owner)| owner.is_none());
        self.add(free.map(|(page, _)| page));
    }

    pub fn set_pages<'a>(&mut self, row: usize, images: impl IntoIterator<Item = &'a SourcePage>) {
        self.rows[row].pages = pages_text(images.into_iter().flat_map(numbers));
    }

    /// Replaces the rows with `count` chapters of about the same length.
    pub fn split_evenly(&mut self, pages: &[SourcePage], count: usize) {
        let count = count.min(pages.len());
        let part = |at: usize| &pages[at * pages.len() / count..(at + 1) * pages.len() / count];
        self.rows = (0..count)
            .map(|at| Row::new((at + 1).to_string(), part(at).iter().flat_map(numbers)))
            .collect();
    }

    /// What does not fit between the chapters and the pages, with up to `limit` page numbers each.
    pub fn problems(&self, limit: Option<usize>) -> Vec<String> {
        let RangeCoverage {
            unassigned_pages,
            overlapping_pages,
            out_of_bounds_pages,
        } = &self.coverage;
        [
            (unassigned_pages, "in no chapter, left out"),
            (
                overlapping_pages,
                "in more than one chapter, going to the first one listed",
            ),
            (out_of_bounds_pages, "in a chapter, but not in the source"),
        ]
        .into_iter()
        .filter(|(pages, _)| !pages.is_empty())
        .map(|(pages, what)| {
            let numbers = format_page_numbers(pages.iter().copied(), limit);
            format!("{} {what}: {numbers}", count(pages.len(), "page"))
        })
        .collect()
    }
}

/// `1 page` or `2 pages`.
pub fn count(count: usize, what: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {what}{s}")
}

/// Reads one `name=page` for each line.
pub fn custom_pages(text: &str) -> Result<Vec<(String, u32)>, String> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let read = |line: &str| {
        let (part, page) = line.rsplit_once('=')?;
        let part = part.trim();
        (!part.is_empty()).then_some((part.to_owned(), page.trim().parse().ok()?))
    };
    lines
        .map(|line| read(line).ok_or_else(|| format!("{line:?} is not like `cover=1`")))
        .collect()
}

/// The images that are picked in the grid.
#[derive(Debug, Default)]
pub struct Selection {
    pub picked: BTreeSet<usize>,
    /// Where a range starts.
    anchor: usize,
}

impl Selection {
    pub fn only(&mut self, image: usize) {
        self.picked = [image].into();
        self.anchor = image;
    }

    pub fn toggle(&mut self, image: usize) {
        if !self.picked.remove(&image) {
            self.picked.insert(image);
        }
        self.anchor = image;
    }

    pub fn extend_to(&mut self, image: usize) {
        self.picked = (image.min(self.anchor)..=image.max(self.anchor)).collect();
    }
}

#[cfg(test)]
mod tests {
    use nmanga_core::chapters::PageSpan;

    use super::*;

    fn pages(spans: &[(u32, Option<u32>)]) -> Vec<SourcePage> {
        let page = |(index, &(first, last)): (usize, &(u32, Option<u32>))| SourcePage {
            index,
            file_name: format!("p{first:03}.png"),
            page: PageSpan { first, last },
        };
        spans.iter().enumerate().map(page).collect()
    }

    fn single(count: u32) -> Vec<SourcePage> {
        pages(&(1..=count).map(|page| (page, None)).collect::<Vec<_>>())
    }

    fn texts(plan: &Plan) -> Vec<(&str, &str)> {
        let rows = plan.rows.iter();
        rows.map(|row| (&*row.number, &*row.pages)).collect()
    }

    #[test]
    fn chapters_take_the_pages_that_are_left() {
        let pages = pages(&[(1, None), (2, Some(3)), (4, None), (6, None), (7, None)]);
        let mut plan = Plan::default();
        plan.add(&pages[..2]);
        plan.update(&pages);
        // A page alone is not the rest of the book.
        plan.rows[0].number = "4.5".into();
        plan.add(&pages[4..]);
        plan.update(&pages);
        plan.add_next(&pages);
        plan.update(&pages);
        assert_eq!(
            texts(&plan),
            [("4.5", "001-003"), ("5", "007-007"), ("6", "004, 006")]
        );
        assert_eq!(plan.owners, [Some(0), Some(0), Some(2), Some(2), Some(1)]);
        assert!(plan.is_ready() && plan.problems(None).is_empty());

        // Nothing is left, so it has to be filled in.
        plan.add_next(&pages);
        plan.update(&pages);
        assert!(matches!(plan.mistakes[3], Some((Column::Pages, _))));
        assert!(!plan.is_ready());
    }

    #[test]
    fn a_row_with_a_mistake_has_no_pages() {
        let pages = single(4);
        let mut plan = Plan::default();
        plan.split_evenly(&pages, 2);
        plan.rows[0].volume = "2-1".into();
        plan.rows[1].title = " End ".into();
        plan.update(&pages);
        assert!(matches!(plan.mistakes[0], Some((Column::Volume, _))));
        assert_eq!(plan.owners, [None, None, Some(1), Some(1)]);
        assert_eq!(plan.chapters[0].name.as_deref(), Some("End"));
        assert_eq!(
            plan.problems(None),
            ["2 pages in no chapter, left out: 001-002"]
        );
    }

    #[test]
    fn even_chapters_are_as_many_as_asked_for() {
        let mut plan = Plan::default();
        plan.split_evenly(&single(10), 6);
        assert_eq!(plan.rows.len(), 6);
        assert_eq!(plan.rows[5].pages, "009-010");
        plan.split_evenly(&single(2), 6);
        assert_eq!(texts(&plan), [("1", "001-001"), ("2", "002-002")]);
        plan.split_evenly(&[], 6);
        assert!(plan.rows.is_empty());
    }

    #[test]
    fn custom_pages_are_read_by_line() {
        assert_eq!(
            custom_pages("cover=1\n\n a=b = 20 "),
            Ok(vec![("cover".into(), 1), ("a=b".into(), 20)])
        );
        for wrong in ["cover", "=1", "cover=one"] {
            assert!(custom_pages(wrong).unwrap_err().contains(wrong));
        }
    }

    #[test]
    fn a_range_starts_at_the_last_click() {
        let mut selection = Selection::default();
        selection.only(5);
        selection.toggle(7);
        selection.extend_to(3);
        selection.extend_to(9);
        assert_eq!(selection.picked, [7, 8, 9].into());
        selection.toggle(8);
        assert_eq!(selection.picked, [7, 9].into());
    }
}
