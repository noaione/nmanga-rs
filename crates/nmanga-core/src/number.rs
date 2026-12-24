//! Chapter, volume and page numbers.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::str::FromStr;

/// The most pages one chapter range may expand to, so `1-4000000000` cannot use up the memory.
const MAX_PAGES: usize = 100_000;

/// Why a number, volume or page range could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NumberError {
    #[error("{0:?} is not a number like 1 or 1.5, or is too large")]
    InvalidNumber(String),
    #[error("omnibus {0:?} names the same volume twice")]
    SameVolume(String),
    #[error("omnibus {0:?} ends before it starts")]
    ReversedVolume(String),
    #[error("chapter range {0:?} has an empty page or range")]
    EmptyPart(String),
    #[error("invalid page number {0:?}")]
    InvalidPage(String),
    #[error("invalid page range {0:?}")]
    InvalidRange(String),
    #[error("page range {0:?} ends before it starts")]
    ReversedRange(String),
    #[error("page range {0:?} goes over {MAX_PAGES} pages")]
    TooManyPages(String),
}

/// Digits only: `u32::from_str` alone would also take a `+` sign.
fn digits(text: &str) -> Option<u32> {
    if !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A chapter or volume number such as `1` or `1.5`.
///
/// The decimal part is an integer, not a fraction: `1.05` is `1.5`, while `1.10` comes after
/// `1.9` and is not `1.1`. A number without a decimal part sorts before `1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Number {
    whole: u32,
    decimal: Option<u32>,
}

impl Number {
    /// The part before the dot.
    pub fn whole(self) -> u32 {
        self.whole
    }

    /// The part after the dot, if there is a dot.
    pub fn decimal(self) -> Option<u32> {
        self.decimal
    }
}

impl FromStr for Number {
    type Err = NumberError;

    fn from_str(data: &str) -> Result<Self, Self::Err> {
        let invalid = || NumberError::InvalidNumber(data.to_owned());
        let (whole, decimal) = match data.trim().split_once('.') {
            Some((whole, decimal)) => (whole, Some(digits(decimal).ok_or_else(invalid)?)),
            None => (data.trim(), None),
        };
        let whole = digits(whole).ok_or_else(invalid)?;
        Ok(Self { whole, decimal })
    }
}

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.whole)?;
        if let Some(decimal) = self.decimal {
            write!(f, ".{decimal}")?;
        }
        Ok(())
    }
}

/// A single volume, or an omnibus of two.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Volume {
    Single(Number),
    Omnibus(Number, Number),
}

/// Reads `1`, `1.5` or `1-2`, each with an optional leading `v`.
impl FromStr for Volume {
    type Err = NumberError;

    fn from_str(data: &str) -> Result<Self, Self::Err> {
        let text = data.trim();
        let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
        let Some((first, second)) = text.split_once('-') else {
            return text.parse().map(Self::Single);
        };
        let (first, second) = (first.parse()?, second.parse()?);
        if first == second {
            return Err(NumberError::SameVolume(data.to_owned()));
        }
        if second < first {
            return Err(NumberError::ReversedVolume(data.to_owned()));
        }
        Ok(Self::Omnibus(first, second))
    }
}

/// Pads the whole part to `digit` places and joins the decimal part with `separator`.
///
/// With `use_minus`, a decimal part of 5 or more has 4 subtracted, so the extra `1.5` is `001x1`.
/// Split chapters `.1` to `.4` then keep their dot and digit, as in `001.1`, so that they never
/// share a name with an extra. A `.` separator subtracts nothing.
pub fn format_daiz_like_numbering(
    number: Number,
    digit: usize,
    use_minus: bool,
    separator: &str,
) -> String {
    let whole = format!("{:0digit$}", number.whole);
    let Some(decimal) = number.decimal else {
        return whole;
    };
    match decimal {
        _ if !use_minus || separator == "." => format!("{whole}{separator}{decimal}"),
        5.. => format!("{whole}{separator}{}", decimal - 4),
        _ => format!("{whole}.{decimal}"),
    }
}

/// The `v01` or `001` part of a name. The volume wins when both are given.
pub fn format_volume_text(
    volume: Option<Volume>,
    chapter: Option<Number>,
    chapter_c_prefix: bool,
    separator: &str,
) -> Option<String> {
    let text = |number| format_daiz_like_numbering(number, 2, false, ".");
    match volume {
        Some(Volume::Single(number)) => Some(format!("v{}", text(number))),
        Some(Volume::Omnibus(first, second)) => Some(format!("v{}-{}", text(first), text(second))),
        None => chapter.map(|number| {
            let prefix = if chapter_c_prefix { "c" } else { "" };
            let number = format_daiz_like_numbering(number, 3, true, separator);
            format!("{prefix}{number}")
        }),
    }
}

/// A chapter and the pages it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterRange {
    pub number: Number,
    pub name: Option<String>,
    pub pages: Vec<u32>,
    /// Only the first page was given, so the chapter runs to the end.
    pub is_single: bool,
    pub volume: Option<Volume>,
}

impl ChapterRange {
    /// `001-020`, `021-end`, `005`, or the runs of hand picked pages. Empty without pages.
    pub fn page_label(&self) -> String {
        if let (true, Some(first)) = (self.is_single, self.pages.first()) {
            return format!("{first:03}-end");
        }
        format_page_numbers(self.pages.iter().copied(), None)
    }

    /// The chapter number as used in names, such as `001x1` for `1.5` and `001.1` for `1.1`.
    pub fn number_label(&self, separator: &str) -> String {
        format_daiz_like_numbering(self.number, 3, true, separator)
    }

    pub fn is_omnibus(&self) -> bool {
        matches!(self.volume, Some(Volume::Omnibus(..)))
    }

    /// A copy of this chapter range with a different volume.
    pub fn with_volume(&self, volume: Option<Volume>) -> Self {
        Self {
            volume,
            ..self.clone()
        }
    }
}

/// Appends one `x` or `x-y` part of a chapter range to `pages`.
fn parse_ch_segment(segment: &str, pages: &mut Vec<u32>) -> Result<(), NumberError> {
    let (start, end) = match segment.split_once('-') {
        Some((first, second)) => {
            let invalid = || NumberError::InvalidRange(segment.to_owned());
            let start = digits(first.trim()).ok_or_else(invalid)?;
            let end = digits(second.trim()).ok_or_else(invalid)?;
            (start, end)
        }
        None => {
            let page =
                digits(segment).ok_or_else(|| NumberError::InvalidPage(segment.to_owned()))?;
            (page, page)
        }
    };
    if end < start {
        return Err(NumberError::ReversedRange(segment.to_owned()));
    }
    // Checked before expanding, and without `end - start + 1` which can overflow.
    if (end - start) as usize >= MAX_PAGES - pages.len() {
        return Err(NumberError::TooManyPages(segment.to_owned()));
    }
    pages.extend(start..=end);
    Ok(())
}

/// Reads `21` (page 21 to the end), `1-20` or `1,5-20` (pages picked by hand).
///
/// Returns the pages in the order they were written, without repeats, and whether this was the
/// open-ended single page form.
pub fn parse_ch_ranges(data: &str) -> Result<(Vec<u32>, bool), NumberError> {
    let segments: Vec<&str> = data.split(',').map(str::trim).collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return Err(NumberError::EmptyPart(data.to_owned()));
    }

    let mut pages = Vec::new();
    for segment in &segments {
        parse_ch_segment(segment, &mut pages)?;
    }
    let mut seen = HashSet::new();
    pages.retain(|page| seen.insert(*page));

    // In a list a bare page is only that page, never "to the end".
    let open_ended = segments.len() == 1 && !segments[0].contains('-');
    Ok((pages, open_ended))
}

/// Pages picked by number, or all odd or even ones, such as `odd,10-12`. Pages count from 1.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageSelection {
    pages: BTreeSet<u32>,
    odd: bool,
    even: bool,
}

impl FromStr for PageSelection {
    type Err = NumberError;

    fn from_str(data: &str) -> Result<Self, Self::Err> {
        let mut selection = Self::default();
        let mut pages = Vec::new();
        for part in data.split(',').map(str::trim) {
            if part.eq_ignore_ascii_case("odd") {
                selection.odd = true;
            } else if part.eq_ignore_ascii_case("even") {
                selection.even = true;
            } else {
                parse_ch_segment(part, &mut pages)?;
            }
        }
        if pages.contains(&0) {
            return Err(NumberError::InvalidPage("0".to_owned()));
        }
        selection.pages.extend(pages);
        Ok(selection)
    }
}

impl PageSelection {
    /// The picked pages of a book with `total` pages, in order.
    pub fn within(&self, total: u32) -> Vec<u32> {
        (1..=total).filter(|&page| self.contains(page)).collect()
    }

    pub fn contains(&self, page: u32) -> bool {
        let marked = if page % 2 == 1 { self.odd } else { self.even };
        marked || self.pages.contains(&page)
    }

    /// The pages picked by number that a book with `total` pages does not have.
    pub fn beyond(&self, total: u32) -> impl Iterator<Item = u32> + '_ {
        self.pages.iter().copied().filter(move |page| *page > total)
    }
}

/// Turns `[3, 4, 5, 9]` into `003-005, 009`. Entries past `limit` are only counted.
pub fn format_page_numbers(numbers: impl IntoIterator<Item = u32>, limit: Option<usize>) -> String {
    let numbers: BTreeSet<u32> = numbers.into_iter().collect();
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for number in numbers {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == number => *end = number,
            _ => runs.push((number, number)),
        }
    }

    let shown = limit.map_or(runs.len(), |limit| limit.min(runs.len()));
    let text = runs[..shown]
        .iter()
        .map(|&run| format_page_run(run))
        .collect::<Vec<_>>()
        .join(", ");
    match runs.len() - shown {
        0 => text,
        more => format!("{text}, … (+{more} more)"),
    }
}

/// A run of consecutive pages as `003` or `003-005`.
fn format_page_run((start, end): (u32, u32)) -> String {
    if start == end {
        format!("{start:03}")
    } else {
        format!("{start:03}-{end:03}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> Number {
        text.parse().unwrap()
    }

    fn chapter(number: &str, name: &str, pages: Vec<u32>, is_single: bool) -> ChapterRange {
        ChapterRange {
            number: n(number),
            name: Some(name.to_owned()),
            pages,
            is_single,
            volume: None,
        }
    }

    fn volume(data: &str) -> Result<Volume, NumberError> {
        data.parse()
    }

    #[test]
    fn daiz_numbering() {
        assert_eq!(format_daiz_like_numbering(n("1"), 3, true, "x"), "001");
        assert_eq!(format_daiz_like_numbering(n("1"), 2, true, "x"), "01");
        assert_eq!(format_daiz_like_numbering(n("1.5"), 3, true, "x"), "001x1");
        assert_eq!(format_daiz_like_numbering(n("1.5"), 2, false, "."), "01.5");
        assert_eq!(format_daiz_like_numbering(n("1.3"), 2, true, "x"), "01.3");
    }

    #[test]
    fn daiz_numbering_edges() {
        assert_eq!(format_daiz_like_numbering(n("1.1"), 3, true, "x"), "001.1");
        assert_eq!(format_daiz_like_numbering(n("1.4"), 3, true, "#"), "001.4");
        assert_eq!(format_daiz_like_numbering(n("1.10"), 3, true, "x"), "001x6");
        assert_eq!(format_daiz_like_numbering(n("1.0"), 3, true, "x"), "001.0");
        assert_eq!(format_daiz_like_numbering(n("1.5"), 3, true, "."), "001.5");
        assert_eq!(
            format_daiz_like_numbering(n("1.10"), 2, false, "."),
            "01.10"
        );
    }

    #[test]
    fn volume_text() {
        let text = |data| format_volume_text(Some(volume(data).unwrap()), None, false, "x");
        assert_eq!(text("1").unwrap(), "v01");
        assert_eq!(text("1.5").unwrap(), "v01.5");
        assert_eq!(text("1-2").unwrap(), "v01-02");
        assert_eq!(text("1-12").unwrap(), "v01-12");
        assert_eq!(text("1.1-2").unwrap(), "v01.1-02");
    }

    #[test]
    fn chapter_text() {
        let text = |number, prefix| format_volume_text(None, Some(n(number)), prefix, "x");
        assert_eq!(text("1", false).unwrap(), "001");
        assert_eq!(text("1.5", false).unwrap(), "001x1");
        assert_eq!(text("1.5", true).unwrap(), "c001x1");
        assert_eq!(format_volume_text(None, None, true, "x"), None);
        let both = format_volume_text(Some(Volume::Single(n("2"))), Some(n("1")), true, "x");
        assert_eq!(both.unwrap(), "v02");
    }

    #[test]
    fn page_ranges() {
        let parse = |data| parse_ch_ranges(data).unwrap();
        assert_eq!(parse("1"), (vec![1], true));
        assert_eq!(parse("1-3"), (vec![1, 2, 3], false));
        assert_eq!(parse("1,2-5"), (vec![1, 2, 3, 4, 5], false));
        assert_eq!(parse("1,5-7"), (vec![1, 5, 6, 7], false));
        assert_eq!(parse("1,5"), (vec![1, 5], false));
        assert_eq!(parse(" 1 , 5-6 ").0, [1, 5, 6]);
        assert_eq!(parse("1-3,2-4").0, [1, 2, 3, 4]);
        assert_eq!(parse("9,1 - 2"), (vec![9, 1, 2], false));
        assert_eq!(parse("3-3"), (vec![3], false));
    }

    #[test]
    fn bad_page_ranges() {
        use NumberError::*;
        let error = |data| parse_ch_ranges(data).unwrap_err();
        assert_eq!(error("1,"), EmptyPart("1,".into()));
        assert_eq!(error(""), EmptyPart("".into()));
        assert_eq!(error("5-1"), ReversedRange("5-1".into()));
        assert_eq!(error("abc"), InvalidPage("abc".into()));
        assert_eq!(error("2,+3"), InvalidPage("+3".into()));
        assert_eq!(error("-3"), InvalidRange("-3".into()));
        assert_eq!(error("1-2-3"), InvalidRange("1-2-3".into()));
        assert_eq!(error("4294967296"), InvalidPage("4294967296".into()));
    }

    #[test]
    fn page_selections() {
        let pick = |data: &str| data.parse::<PageSelection>().unwrap().within(7);
        assert_eq!(pick("odd"), [1, 3, 5, 7]);
        assert_eq!(pick("EVEN, 5-6"), [2, 4, 5, 6]);
        assert_eq!(pick("3,1,3,6-99"), [1, 3, 6, 7]);
        let past: PageSelection = "2,8-9".parse().unwrap();
        assert_eq!(past.beyond(7).collect::<Vec<_>>(), [8, 9]);
        for data in ["", "0", "0-2", "3-1", "1,", "-1", "all"] {
            assert!(data.parse::<PageSelection>().is_err(), "{data:?}");
        }
    }

    #[test]
    fn huge_page_ranges_are_refused() {
        for data in [
            "1-4000000000",
            "0-4294967295",
            "1-100000,5",
            "1-60000,1-60000",
        ] {
            let result = parse_ch_ranges(data);
            assert!(
                matches!(result, Err(NumberError::TooManyPages(_))),
                "{data}"
            );
        }
        assert_eq!(parse_ch_ranges("1-100000").unwrap().0.len(), MAX_PAGES);
    }

    #[test]
    fn page_digits() {
        assert_eq!(digits("1"), Some(1));
        assert_eq!(digits("1.2"), None);
        assert_eq!(digits(""), None);
    }

    #[test]
    fn numbers() {
        assert_eq!((n("1.2").whole(), n("1.2").decimal()), (1, Some(2)));
        assert_eq!((n("1").whole(), n("1").decimal()), (1, None));
        assert!("a".parse::<Number>().is_err());
        assert!("1.2.3".parse::<Number>().is_err());
    }

    #[test]
    fn numbers_keep_trailing_zeros_but_not_leading_ones() {
        assert_eq!(n("1.05"), n("1.5"));
        assert_ne!(n("1.10"), n("1.1"));
        assert_eq!(n("1.05").to_string(), "1.5");
        assert_eq!(n("1.10").to_string(), "1.10");
        assert_eq!(n("1.00").to_string(), "1.0");
        assert_eq!(n("001").to_string(), "1");
        assert_eq!(n(" 2 ").to_string(), "2");
    }

    #[test]
    fn numbers_are_ordered_by_their_parts() {
        let ordered = ["1", "1.0", "1.1", "1.2", "1.9", "1.10", "1.15", "2"];
        for pair in ordered.windows(2) {
            assert!(n(pair[0]) < n(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn bad_numbers() {
        for text in [
            "",
            " ",
            ".",
            "1.",
            ".5",
            "-1",
            "+1",
            "1.-5",
            "1.+5",
            "1e3",
            "inf",
            "nan",
            "1_000",
            "1 .5",
            "١",
            "4294967296",
            "1.4294967296",
        ] {
            assert!(text.parse::<Number>().is_err(), "{text:?}");
        }
    }

    #[test]
    fn volumes() {
        assert_eq!(volume("1"), Ok(Volume::Single(n("1"))));
        assert_eq!(volume("v01-02"), Ok(Volume::Omnibus(n("1"), n("2"))));
        assert_eq!(volume(" V 1.5 "), Ok(Volume::Single(n("1.5"))));
        // Kept as written, not sorted.
        assert_eq!(volume("1 - 2"), Ok(Volume::Omnibus(n("1"), n("2"))));
        assert_eq!(
            volume("2-1"),
            Err(NumberError::ReversedVolume("2-1".into()))
        );
        assert_eq!(
            volume("1.10-1.9"),
            Err(NumberError::ReversedVolume("1.10-1.9".into()))
        );
        assert!(volume("1.1-1.10").is_ok());
        assert_eq!(volume("1-01"), Err(NumberError::SameVolume("1-01".into())));
        assert_eq!(
            volume("1.5-1.05"),
            Err(NumberError::SameVolume("1.5-1.05".into()))
        );
        assert_eq!(volume("1-x"), Err(NumberError::InvalidNumber("x".into())));
        for data in ["", "v", "vv1", "v1-v2", "-1", "1-", "1-2-3"] {
            assert!(volume(data).is_err(), "{data:?}");
        }
    }

    #[test]
    fn page_labels() {
        let label = |pages, is_single| chapter("1", "", pages, is_single).page_label();
        assert_eq!(label((0..42).collect(), true), "000-end");
        assert_eq!(label((0..52).collect(), false), "000-051");
        assert_eq!(label(vec![1, 5, 6, 7], false), "001, 005-007");
        assert_eq!(label(vec![7, 1, 5, 6, 5], false), "001, 005-007");
        assert_eq!(label(vec![5], false), "005");
        assert_eq!(label(vec![0, u32::MAX], false), "000, 4294967295");
        assert_eq!(label(vec![], false), "");
        assert_eq!(label(vec![], true), "");
    }

    #[test]
    fn chapter_ranges() {
        let first = chapter("1", "Introduction", (0..42).collect(), true);
        let extra = chapter("1.5", "Extra Story", (0..52).collect(), false);
        let split = chapter("2.1", "Split A", (52..70).collect(), false);

        assert!(first != extra);
        assert!(first != chapter("1", "Unknown", (0..42).collect(), true));
        assert_eq!(first.number, n("1"));

        assert_eq!(first.number_label("x"), "001");
        assert_eq!(extra.number_label("x"), "001x1");
        assert_eq!(split.number_label("x"), "002.1");
    }

    #[test]
    fn chapter_volumes() {
        let plain = chapter("1", "", vec![1], true);
        let omnibus = plain.with_volume(Some(volume("1-2").unwrap()));
        assert_eq!(omnibus.volume, Some(Volume::Omnibus(n("1"), n("2"))));
        assert!(omnibus.is_omnibus());
        assert!(!plain.is_omnibus());
        assert!(!plain.with_volume(Some(Volume::Single(n("1")))).is_omnibus());
        assert_eq!(omnibus.pages, plain.pages);
    }

    #[test]
    fn page_numbers() {
        assert_eq!(format_page_numbers([3, 4, 5, 9], None), "003-005, 009");
        assert_eq!(format_page_numbers([1], None), "001");
        assert_eq!(format_page_numbers([], None), "");
        assert_eq!(format_page_numbers([5, 3, 4, 3], None), "003-005");
        assert_eq!(
            format_page_numbers([1, 3, 5, 7], Some(2)),
            "001, 003, … (+2 more)"
        );
        assert_eq!(format_page_numbers([1, 3, 5], Some(3)), "001, 003, 005");
    }
}
