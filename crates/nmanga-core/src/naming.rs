//! Release file names, written and read back.
//!
//! The names that come out are plain text, because the same text goes into image tags.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::{Captures, Regex};
use unicode_normalization::UnicodeNormalization;

use crate::number::{Number, Volume, format_daiz_like_numbering};

/// How a release was published, and how names spell it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MangaPublication {
    /// The name a user picks it by.
    pub name: &'static str,
    /// The tag in image names, empty for no tag.
    pub image: &'static str,
    /// The tag in archive names.
    pub archive: &'static str,
    pub description: &'static str,
}

const fn publication(
    name: &'static str,
    image: &'static str,
    archive: &'static str,
    description: &'static str,
) -> MangaPublication {
    MangaPublication {
        name,
        image,
        archive,
        description,
    }
}

pub const MANGA_PUBLICATION_TYPES: [MangaPublication; 8] = [
    publication(
        "digital",
        "dig",
        "Digital",
        "Digital manga release from Amazon, etc.",
    ),
    publication(
        "magazine",
        "mag",
        "c2c",
        "Magazine release, can be used for scanlation batch.",
    ),
    publication(
        "scan",
        "c2c",
        "c2c",
        "Scanned manga release, physical turned to digital.",
    ),
    publication(
        "web",
        "web",
        "Digital",
        "Webcomic release, from many kind of website that are not using volume format.",
    ),
    publication(
        "digital-raw",
        "raw-d",
        "Digital",
        "Digital raw release, from Amazon.co.jp, etc.",
    ),
    publication(
        "magazine-raw",
        "raw-m",
        "c2c",
        "Magazine raw release, can be used for scanlation batch.",
    ),
    publication("mix", "mix", "Digital", "Mixed release format"),
    publication(
        "none",
        "",
        "Digital",
        "No publication type used in image filename, Digital in archive filename",
    ),
];

/// The brackets around the ripper credit in archive names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BracketType {
    Square,
    Round,
    Curly,
}

/// Blank optional text counts as not given, so names never get empty brackets.
fn filled(text: Option<&str>) -> Option<&str> {
    text.map(str::trim).filter(|text| !text.is_empty())
}

/// What goes into an archive name.
#[derive(Debug, Clone, Copy)]
pub struct ArchiveName<'a> {
    pub title: &'a str,
    pub year: u32,
    pub publication: &'a MangaPublication,
    pub ripper_credit: &'a str,
    pub bracket_type: BracketType,
    /// `v01`, `v01-02` or `001`, see [`format_volume_text`](crate::number::format_volume_text).
    pub volume_text: Option<&'a str>,
    pub extra_metadata: Option<&'a str>,
    /// Only shown from the second release on.
    pub revision: Option<u32>,
}

/// `Title v01 (2023) (Digital) [nao]`, without an extension.
///
/// The result is not safe as a file name: pass it through [`secure_filename`] first.
pub fn format_archive_filename(release: &ArchiveName<'_>) -> String {
    let (left, right) = match release.bracket_type {
        BracketType::Square => ('[', ']'),
        BracketType::Round => ('(', ')'),
        BracketType::Curly => ('{', '}'),
    };
    let volume = release
        .volume_text
        .map(|text| format!(" {text}"))
        .unwrap_or_default();
    let extra = filled(release.extra_metadata)
        .map(|text| format!("({text}) "))
        .unwrap_or_default();
    let ArchiveName {
        title,
        year,
        publication,
        ripper_credit,
        ..
    } = release;
    let tag = publication.archive;
    let mut name = format!("{title}{volume} ({year}) {extra}({tag}) {left}{ripper_credit}{right}");
    if let Some(revision @ 2..) = release.revision {
        name += &format!(" (v{revision})");
    }
    name
}

/// What goes into the name of one page.
#[derive(Debug, Clone, Copy)]
pub struct ImageName<'a> {
    pub title: &'a str,
    /// Written as `Unknown Publisher` when empty.
    pub publisher: &'a str,
    pub chapter: Number,
    pub chapter_title: Option<&'a str>,
    /// The chapter numbers in the release, which decide how split chapters are numbered. May be
    /// empty.
    pub chapters: &'a [Number],
    /// The page or spread, such as `001` or `001-002`.
    pub page: &'a str,
    pub publication: &'a MangaPublication,
    pub ripper_credit: &'a str,
    /// An omnibus is written as its first volume.
    pub volume: Option<Volume>,
    /// Written in place of the volume when there is none, such as `OShot` or `NA`.
    pub fallback_volume_name: &'a str,
    pub extra_metadata: Option<&'a str>,
    /// `HQ` or `LQ`.
    pub image_quality: Option<&'a str>,
    /// Only shown from the second release on.
    pub revision: Option<u32>,
}

/// `Title - c001 (v01) - p000 [dig] [Chapter] [Publisher] [nao]`, without an extension.
///
/// The result is not safe as a file name: pass it through [`secure_filename`] first.
pub fn format_daiz_like_filename(image: &ImageName<'_>) -> String {
    let whole = image.chapter.whole();
    let mut chapter = format!("{whole:03}");
    if let Some(decimal) = image.chapter.decimal() {
        let mut decimals: BTreeSet<u32> = image
            .chapters
            .iter()
            .filter(|number| number.whole() == whole)
            .filter_map(|number| number.decimal())
            .collect();
        decimals.insert(decimal);
        if decimals.first().is_some_and(|&smallest| smallest >= 5) {
            chapter = format!("{chapter}x{}", decimal - 4);
        } else {
            // Split chapters are numbered by position, and the real number follows.
            let position = decimals.range(..=decimal).count();
            chapter = format!("{chapter}x{position} (c{chapter}.{decimal})");
        }
    }

    let volume = match image.volume {
        Some(Volume::Single(number) | Volume::Omnibus(number, _)) => {
            format!("v{}", format_daiz_like_numbering(number, 2, true, "x"))
        }
        None => image.fallback_volume_name.to_owned(),
    };

    let ImageName { title, page, .. } = image;
    let mut name = format!("{title} - c{chapter} ({volume}) - p{page}");
    let tags = [
        filled(image.extra_metadata),
        filled(Some(image.publication.image)),
        filled(image.chapter_title),
        Some(filled(Some(image.publisher)).unwrap_or(UNKNOWN_PUBLISHER)),
        Some(image.ripper_credit),
    ];
    for tag in tags.into_iter().flatten() {
        name += &format!(" [{tag}]");
    }
    if let Some(quality) = filled(image.image_quality) {
        name += &format!(" {{{quality}}}");
    }
    if let Some(revision @ 2..) = image.revision {
        name += &format!(" {{r{revision}}}");
    }
    name
}

const UNKNOWN_PUBLISHER: &str = "Unknown Publisher";

/// A title or publisher too long to be searched for.
#[derive(Debug, thiserror::Error)]
#[error("cannot search for this name: {0}")]
pub struct PatternError(#[from] regex::Error);

/// `01`, `01.5`, or `01x1` and `01#1`, where `x1` means `.5`.
const NUMBER: &str = r"[0-9]+(?:[.x#][0-9]+)?";

fn read_number(text: &str) -> Option<Number> {
    match text.split_once(['x', '#']) {
        Some((whole, extra)) => {
            let decimal = extra.parse::<u32>().ok()?.checked_add(4)?;
            format!("{whole}.{decimal}").parse().ok()
        }
        None => text.parse().ok(),
    }
}

/// Finds volumes of one series, such as `Title v01 (2023)`.
#[derive(Debug, Clone)]
pub struct VolumePattern(Regex);

impl VolumePattern {
    /// With `limit_credit`, only names that carry this ripper credit match.
    pub fn new(title: &str, limit_credit: Option<&str>) -> Result<Self, PatternError> {
        let title = file_name_pattern(title);
        let mut pattern = format!("^{title} v({NUMBER})(?:-({NUMBER}))?");
        if let Some(credit) = limit_credit {
            pattern += &format!(r".*[\[\(\{{]{}", file_name_pattern(credit));
        }
        Ok(Self(Regex::new(&pattern)?))
    }

    /// `None` when the name is not a volume of this series.
    pub fn parse(&self, name: &str) -> Option<Volume> {
        // Or the 7 would be read as a decimal part.
        let name = name.strip_suffix(".7z").unwrap_or(name);
        read_volume(&self.0.captures(&name.nfc().collect::<String>())?)
    }
}

/// The volume in the first two groups, where the second one is the end of an omnibus.
fn read_volume(captures: &Captures<'_>) -> Option<Volume> {
    let first = read_number(&captures[1])?;
    let Some(last) = captures.get(2) else {
        return Some(Volume::Single(first));
    };
    let last = read_number(last.as_str())?;
    (first < last).then_some(Volume::Omnibus(first, last))
}

/// A chapter read from a page name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterName {
    pub number: Number,
    /// Volume 0 for text such as `OShot` or `NA`.
    pub volume: Option<Number>,
    /// As written, only read when a publisher is given.
    pub title: Option<String>,
}

/// Finds chapters in the page names of one series.
#[derive(Debug, Clone)]
pub struct ChapterPattern(Regex);

impl ChapterPattern {
    /// The chapter title sits between the publication tag and the publisher, so it is only read
    /// when `publisher` is given. Names without a publication tag then do not match.
    pub fn new(title: &str, publisher: Option<&str>) -> Result<Self, PatternError> {
        let title = file_name_pattern(title);
        let mut pattern = format!(
            r"^{title} - c(?P<number>[0-9]+(?:[.x#][0-9]+)?)(?: ?\(?c?(?P<actual>[0-9]+\.[0-9]+)\)?)?(?: ?\(?(?P<volume>v{NUMBER}|[A-Za-z][A-Za-z -]*)\)?)? ?- p[0-9]"
        );
        if let Some(publisher) = publisher {
            let publisher = filled(Some(publisher)).unwrap_or(UNKNOWN_PUBLISHER);
            let publisher = file_name_pattern(publisher);
            pattern += &format!(
                r".* \[(?:dig|web|c2c|mag|mix|scan|paper|raw|raw-d|raw-dig|raw-digital|raw-m|raw-mag|raw-magazine)\] (?:\[(?P<title>.*)\] )?\[{publisher}"
            );
        }
        Ok(Self(Regex::new(&pattern)?))
    }

    /// `None` when the name is not a page of this series.
    pub fn parse(&self, name: &str) -> Option<ChapterName> {
        let name: String = name.nfc().collect();
        let captures = self.0.captures(&name)?;
        let group = |name| captures.name(name).map(|found| found.as_str());

        let number = actual_or_fallback(group("actual"), read_number(group("number")?)?);
        let volume = match group("volume") {
            Some(text) => Some(
                match text
                    .strip_prefix('v')
                    .filter(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                {
                    Some(number) => read_number(number)?,
                    None => "0".parse().ok()?,
                },
            ),
            None => None,
        };
        let title = filled(group("title")).map(str::to_owned);

        Some(ChapterName {
            number,
            volume,
            title,
        })
    }
}

/// The real number written after a split chapter, as in `c002x1 (c002.1)`, wins.
fn actual_or_fallback(actual: Option<&str>, fallback: Number) -> Number {
    actual
        .and_then(|actual| actual.parse().ok())
        .unwrap_or(fallback)
}

/// The folder or archive name of a chapter, such as `01.001.5 - Title`.
///
/// The result is not safe as a file name: pass it through [`secure_filename`] first.
pub fn create_chapter(chapter: &ChapterName, has_publisher: bool) -> String {
    let text = |number, digits| format_daiz_like_numbering(number, digits, false, ".");
    let mut name = text(chapter.number, 3);
    if let Some(volume) = chapter.volume {
        name = format!("{}.{name}", text(volume, 2));
    }
    match (&chapter.title, chapter.number.decimal()) {
        (Some(title), _) => {
            // Only a stray bracket is removed, so that `Part [1]` stays whole.
            let stray = title.matches(']').count() > title.matches('[').count();
            let title = if stray { clean_title(title) } else { title };
            name += &format!(" - {title}");
        }
        // Below 5 it is a part of a split chapter.
        (None, Some(decimal @ 5..)) if has_publisher => {
            name += &format!(" - Extra {}", decimal - 4);
        }
        (None, _) => {}
    }
    name
}

/// The page or spread in a file name, with the text around it.
///
/// `prefix`, `p`, `text` and `suffix` put together give the name again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageName<'a> {
    pub prefix: &'a str,
    /// The digits as written, such as `0001` or `001-002`.
    pub text: &'a str,
    pub suffix: &'a str,
    pub first: u32,
    /// The other page of a spread.
    pub last: Option<u32>,
}

impl PageName<'_> {
    /// The name of the spread from this page to `last`, as `spreads join` names it, without an
    /// extension.
    pub fn joined(&self, last: u32) -> String {
        format!("{}p{:03}-{last:03}{}", self.prefix, self.first, self.suffix)
    }
}

/// The last `p001` or `p001-002` whose leading text passes `lead`.
fn find_page(name: &str, lead: impl Fn(&str) -> bool) -> Option<PageName<'_>> {
    static PAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"p([0-9]+)(?:-([0-9]+))?").expect("fixed pattern"));

    let captures = PAGE
        .captures_iter(name)
        .filter(|captures| lead(&name[..captures.get_match().start()]))
        .last()?;
    let found = captures.get_match();
    let first = captures[1].parse().ok()?;
    let last = match captures.get(2) {
        Some(last) => Some(last.as_str().parse().ok()?),
        None => None,
    };
    if last.is_some_and(|last| last < first) {
        return None;
    }
    Some(PageName {
        prefix: &name[..found.start()],
        text: &name[found.start() + 1..found.end()],
        suffix: &name[found.end()..],
        first,
        last,
    })
}

/// Reads the page of any name. A `p` after a letter, as in `Group2`, is not a page.
pub fn parse_page_name(name: &str) -> Option<PageName<'_>> {
    find_page(name, |prefix| !prefix.ends_with(char::is_alphabetic))
}

/// A page named like `Title - v01 - p000`, before it is renamed for a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComicName<'a> {
    pub title: &'a str,
    pub volume: Option<Volume>,
    /// Its `prefix` still holds the title and volume.
    pub page: PageName<'a>,
}

pub fn parse_comic_name(name: &str) -> Option<ComicName<'_>> {
    static VOLUME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!("- v({NUMBER})(?:-({NUMBER}))?$")).expect("fixed pattern")
    });

    let page = find_page(name, |prefix| prefix.ends_with(" - "))?;
    let head = page.prefix.strip_suffix(" - ")?;
    let (title, volume) = match VOLUME.captures(head) {
        Some(captures) => (
            &head[..captures.get_match().start()],
            Some(read_volume(&captures)?),
        ),
        None => (head, None),
    };
    let title = title.trim_end();
    (!title.is_empty()).then_some(ComicName {
        title,
        volume,
        page,
    })
}

/// What stands for a character that file systems refuse, or for an emoji.
fn secure_char(c: char) -> char {
    match c {
        '/' => '／',
        ':' => '：',
        '<' => '＜',
        '>' => '＞',
        '"' => '”',
        '\\' => '＼',
        '?' => '？',
        '*' => '⋆',
        '|' => '｜',
        '\u{1f1e0}'..='\u{1f1ff}'
        | '\u{1f300}'..='\u{1f64f}'
        | '\u{1f680}'..='\u{1faff}'
        | '\u{2702}'..='\u{27b0}' => '_',
        c => c,
    }
}

/// Swaps characters that file systems refuse for lookalikes, and blanks out emoji. Control
/// characters are dropped, as Windows takes none of them.
pub fn secure_filename(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_ascii_control())
        .map(secure_char)
        .collect()
}

/// A pattern for `text` as it is in a file name, where some characters may have been swapped. The
/// Python version also drops `#`.
fn file_name_pattern(text: &str) -> String {
    text.nfc()
        .map(|c| {
            let written = regex::escape(c.encode_utf8(&mut [0; 4]));
            match secure_char(c) {
                '#' => "#?".to_owned(),
                safe if safe != c => format!("(?:{written}|{safe})"),
                _ => written,
            }
        })
        .collect()
}

/// A release name made safe to use as a file name, without its extension. Tags keep the text.
///
/// Outside Windows only `/` and NUL cannot be in a name, so everything else stays as written.
pub fn release_filename(name: &str) -> String {
    if cfg!(windows) {
        return secure_filename(name);
    }
    name.replace('\0', "").replace('/', "／")
}

/// Removes one trailing `]`.
pub fn clean_title(title: &str) -> &str {
    title.strip_suffix(']').unwrap_or(title)
}

/// Whether a volume name means there is no volume.
pub fn is_oneshot(title: &str) -> bool {
    ["na", "oshot", "oneshot", "one-shot", "one shot"].contains(&title.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::number::format_volume_text;

    const DIGITAL: &MangaPublication = &MANGA_PUBLICATION_TYPES[0];
    const SCAN: &MangaPublication = &MANGA_PUBLICATION_TYPES[2];
    const DIGITAL_RAW: &MangaPublication = &MANGA_PUBLICATION_TYPES[4];
    const NONE: &MangaPublication = &MANGA_PUBLICATION_TYPES[7];

    fn n(text: &str) -> Number {
        text.parse().unwrap()
    }

    fn v(text: &str) -> Volume {
        text.parse().unwrap()
    }

    fn image<'a>(chapter: &str, title: Option<&'a str>, page: &'a str) -> ImageName<'a> {
        ImageName {
            title: "Test Title",
            publisher: "Real Publisher",
            chapter: n(chapter),
            chapter_title: title,
            chapters: &[],
            page,
            publication: DIGITAL,
            ripper_credit: "nao",
            volume: None,
            fallback_volume_name: "OShot",
            extra_metadata: None,
            image_quality: None,
            revision: None,
        }
    }

    fn written(image: &ImageName<'_>) -> String {
        format_daiz_like_filename(image)
    }

    #[test]
    fn normal_chapter() {
        let base = image("1", Some("Introduction"), "000");
        let with = |change: fn(&mut ImageName<'_>)| {
            let mut changed = base;
            change(&mut changed);
            written(&changed)
        };
        let plain = "Test Title - c001 (OShot) - p000 [dig] [Introduction] [Real Publisher] [nao]";
        assert_eq!(written(&base), plain);
        assert_eq!(
            with(|i| i.volume = Some(v("1"))),
            "Test Title - c001 (v01) - p000 [dig] [Introduction] [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| i.image_quality = Some("HQ")),
            format!("{plain} {{HQ}}")
        );
        assert_eq!(with(|i| i.revision = Some(2)), format!("{plain} {{r2}}"));
        assert_eq!(with(|i| i.revision = Some(1)), plain);
        assert_eq!(
            with(|i| {
                i.image_quality = Some("HQ");
                i.revision = Some(2);
            }),
            format!("{plain} {{HQ}} {{r2}}")
        );
        assert_eq!(
            with(|i| i.chapter_title = None),
            "Test Title - c001 (OShot) - p000 [dig] [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| {
                i.chapter_title = None;
                i.publication = NONE;
            }),
            "Test Title - c001 (OShot) - p000 [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| i.extra_metadata = Some("Cover")),
            "Test Title - c001 (OShot) - p000 [Cover] [dig] [Introduction] [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| {
                i.chapter_title = None;
                i.extra_metadata = Some("Cover");
            }),
            "Test Title - c001 (OShot) - p000 [Cover] [dig] [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| {
                i.chapter_title = None;
                i.extra_metadata = Some("Cover");
                i.publication = NONE;
            }),
            "Test Title - c001 (OShot) - p000 [Cover] [Real Publisher] [nao]"
        );
        assert_eq!(
            with(|i| {
                i.publisher = "";
                i.extra_metadata = Some(" ");
                i.chapter_title = Some("");
            }),
            "Test Title - c001 (OShot) - p000 [dig] [Unknown Publisher] [nao]"
        );
    }

    #[test]
    fn extra_chapter() {
        let base = image("1.5", Some("Extra Story"), "000");
        let plain = "Test Title - c001x1 (OShot) - p000 [dig] [Extra Story] [Real Publisher] [nao]";
        assert_eq!(written(&base), plain);
        let mut changed = base;
        changed.volume = Some(v("1"));
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (v01) - p000 [dig] [Extra Story] [Real Publisher] [nao]"
        );
        changed = base;
        changed.image_quality = Some("HQ");
        assert_eq!(written(&changed), format!("{plain} {{HQ}}"));
        changed.revision = Some(2);
        assert_eq!(written(&changed), format!("{plain} {{HQ}} {{r2}}"));
        changed.image_quality = None;
        assert_eq!(written(&changed), format!("{plain} {{r2}}"));

        changed = base;
        changed.chapter_title = None;
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (OShot) - p000 [dig] [Real Publisher] [nao]"
        );
        changed.publication = NONE;
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (OShot) - p000 [Real Publisher] [nao]"
        );
        changed.extra_metadata = Some("Cover");
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (OShot) - p000 [Cover] [Real Publisher] [nao]"
        );
        changed.publication = DIGITAL;
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (OShot) - p000 [Cover] [dig] [Real Publisher] [nao]"
        );
        changed.chapter_title = Some("Extra Story");
        assert_eq!(
            written(&changed),
            "Test Title - c001x1 (OShot) - p000 [Cover] [dig] [Extra Story] [Real Publisher] [nao]"
        );
    }

    #[test]
    fn split_chapters() {
        let release = ["2.1", "2.2", "2.5", "2.6"].map(n);
        let with_whole = ["2", "2.1"].map(n);
        let name = |chapter, chapters| {
            let mut page = image(chapter, None, "052");
            page.chapters = chapters;
            written(&page)
                .split_once(" (OShot)")
                .unwrap()
                .0
                .replace("Test Title - ", "")
        };
        assert_eq!(name("2.1", &[]), "c002x1 (c002.1)");
        assert_eq!(name("2.1", &release), "c002x1 (c002.1)");
        assert_eq!(name("2.2", &release), "c002x2 (c002.2)");
        assert_eq!(name("2.5", &release), "c002x3 (c002.5)");
        assert_eq!(name("2.1", &release[..1]), "c002x1 (c002.1)");
        assert_eq!(name("2.5", &release[2..3]), "c002x1");
        assert_eq!(name("2.6", &release[2..]), "c002x2");
        assert_eq!(name("2.10", &[]), "c002x6");
        // The whole chapter does not take a position.
        assert_eq!(name("2.1", &with_whole), "c002x1 (c002.1)");
        assert_eq!(name("2", &with_whole), "c002");
        // A list without the chapter, or without its whole number.
        assert_eq!(name("2.6", &release[..2]), "c002x3 (c002.6)");
        assert_eq!(name("2.1", &release[2..]), "c002x1 (c002.1)");
        assert_eq!(name("3.5", &release), "c003x1");
    }

    #[test]
    fn real_world_release() {
        let chapters = [
            ("7", "The Village of Talas", "000"),
            ("8", "Escort, Part 1", "027"),
            ("9", "Escort, Part 2", "051"),
            ("10", "Gotania", "077"),
            ("11", "The Adventurers Guild", "101"),
            ("12", "The Fall of Starvake", "133"),
            ("13", "Reasons", "157"),
            ("13.5", "Cleria's Conversation With the Spirits", "183"),
        ];
        let numbers = chapters.map(|(number, ..)| n(number));
        let names = chapters.map(|(number, title, page)| {
            let mut name = image(number, Some(title), page);
            name.title = "Captain Corinth";
            name.publisher = "One Peace Books";
            name.volume = Some(v("2"));
            name.chapters = &numbers;
            name.extra_metadata = (page == "000").then_some("Cover");
            name.revision = Some(1);
            written(&name)
        });
        assert_eq!(
            names,
            [
                "Captain Corinth - c007 (v02) - p000 [Cover] [dig] [The Village of Talas] [One Peace Books] [nao]",
                "Captain Corinth - c008 (v02) - p027 [dig] [Escort, Part 1] [One Peace Books] [nao]",
                "Captain Corinth - c009 (v02) - p051 [dig] [Escort, Part 2] [One Peace Books] [nao]",
                "Captain Corinth - c010 (v02) - p077 [dig] [Gotania] [One Peace Books] [nao]",
                "Captain Corinth - c011 (v02) - p101 [dig] [The Adventurers Guild] [One Peace Books] [nao]",
                "Captain Corinth - c012 (v02) - p133 [dig] [The Fall of Starvake] [One Peace Books] [nao]",
                "Captain Corinth - c013 (v02) - p157 [dig] [Reasons] [One Peace Books] [nao]",
                "Captain Corinth - c013x1 (v02) - p183 [dig] [Cleria's Conversation With the Spirits] [One Peace Books] [nao]",
            ]
        );
    }

    #[test]
    fn image_volumes() {
        let volume = |volume| {
            let mut name = image("1", None, "000");
            name.volume = Some(v(volume));
            written(&name)
                .replace("Test Title - c001 (", "")
                .split_once(')')
                .unwrap()
                .0
                .to_owned()
        };
        assert_eq!(volume("1.5"), "v01x1");
        assert_eq!(volume("1.1"), "v01.1");
        assert_eq!(volume("1-2"), "v01");
        assert_eq!(volume("1.5-2"), "v01x1");
    }

    fn archive<'a>(
        publication: &'a MangaPublication,
        volume_text: Option<&'a str>,
    ) -> ArchiveName<'a> {
        ArchiveName {
            title: "Test Title",
            year: 2023,
            publication,
            ripper_credit: "nao",
            bracket_type: BracketType::Square,
            volume_text,
            extra_metadata: None,
            revision: None,
        }
    }

    #[test]
    fn archive_names() {
        let name = |publication, volume| format_archive_filename(&archive(publication, volume));
        assert_eq!(name(DIGITAL, None), "Test Title (2023) (Digital) [nao]");
        assert_eq!(name(SCAN, None), "Test Title (2023) (c2c) [nao]");
        assert_eq!(
            name(DIGITAL, Some("v01")),
            "Test Title v01 (2023) (Digital) [nao]"
        );
        assert_eq!(name(SCAN, Some("v01")), "Test Title v01 (2023) (c2c) [nao]");

        let mut release = archive(DIGITAL_RAW, Some("v01"));
        release.extra_metadata = Some(" JPN ");
        assert_eq!(
            format_archive_filename(&release),
            "Test Title v01 (2023) (JPN) (Digital) [nao]"
        );
        release.extra_metadata = Some("");
        release.revision = Some(3);
        release.bracket_type = BracketType::Curly;
        assert_eq!(
            format_archive_filename(&release),
            "Test Title v01 (2023) (Digital) {nao} (v3)"
        );
        release.revision = Some(1);
        release.bracket_type = BracketType::Round;
        assert_eq!(
            format_archive_filename(&release),
            "Test Title v01 (2023) (Digital) (nao)"
        );
    }

    #[test]
    fn publication_names() {
        let names: Vec<&str> = MANGA_PUBLICATION_TYPES.iter().map(|p| p.name).collect();
        assert_eq!(
            names,
            [
                "digital",
                "magazine",
                "scan",
                "web",
                "digital-raw",
                "magazine-raw",
                "mix",
                "none"
            ]
        );
    }

    #[test]
    fn volume_pattern() {
        let pattern = VolumePattern::new("Real Manga", None).unwrap();
        let read = |name| pattern.parse(name);
        assert_eq!(read("Real Manga 1"), None);
        assert_eq!(read("Real Manga v01"), Some(v("1")));
        assert_eq!(read("Real Manga v01 (2023) (Digital) (nao)"), Some(v("1")));
        assert_eq!(read("Real Manga v1.cbz"), Some(v("1")));
        assert_eq!(read("Real Manga v01.10.cbz"), Some(v("1.10")));
        assert_eq!(read("Real Manga v100"), Some(v("100")));
        assert_eq!(read("Real Manga v01x1 (2023)"), Some(v("1.5")));
        assert_eq!(read("Real Manga v01-02 (2023)"), Some(v("1-2")));
        assert_eq!(read("Real Manga v02-01"), None);
        assert_eq!(read("Real Manga v01.7z"), Some(v("1")));
        assert_eq!(read("Real Manga v4294967296"), None);
        assert_eq!(read("The Real Manga v01"), None);
        assert_eq!(read("Real Manga v١"), None);
    }

    #[test]
    fn volume_pattern_with_credit() {
        let pattern = VolumePattern::new("Real Manga", Some("danke")).unwrap();
        assert_eq!(pattern.parse("Real Manga v01"), None);
        assert_eq!(pattern.parse("Real Manga v01 (2023) (Digital) (nao)"), None);
        for name in [
            "Real Manga v01 (2023) (Digital) (danke)",
            "Real Manga v01 (2023) (Digital) [danke-Empire]",
        ] {
            assert_eq!(pattern.parse(name), Some(v("1")), "{name}");
        }
        // The credit is text, not a pattern.
        let pattern = VolumePattern::new("A+ (B)", Some("x.y)")).unwrap();
        assert_eq!(pattern.parse("A+ (B) v01 (x.y)"), Some(v("1")));
        assert_eq!(pattern.parse("A+ (B) v01 (xzy)"), None);
    }

    #[test]
    fn chapter_pattern() {
        let pattern = ChapterPattern::new("Real Manga", None).unwrap();
        for chapter in ["c001", "c001x1", "c001x1 (c000.1)"] {
            for volume in ["v01", "OShot"] {
                for page in ["p001", "p001-002"] {
                    let name = format!("Real Manga - {chapter} ({volume}) - {page}");
                    assert!(pattern.parse(&name).is_some(), "{name}");
                }
            }
        }
        assert_eq!(pattern.parse("Other - c001 (v01) - p001"), None);
        assert_eq!(pattern.parse("Real Manga - v01 - p001"), None);
        assert_eq!(pattern.parse("Real Manga - c4294967296 - p001"), None);
        assert_eq!(pattern.parse("Real Manga - c001x4294967295 - p001"), None);

        let read = |middle: &str| {
            let name = format!("Real Manga - {middle} - p001");
            let chapter = pattern.parse(&name).unwrap();
            (chapter.number, chapter.volume)
        };
        assert_eq!(read("c001x1 (v01x1)"), (n("1.5"), Some(n("1.5"))));
        assert_eq!(read("c001x6 (v01.1)"), (n("1.10"), Some(n("1.1"))));
        assert_eq!(read("c001#1 (NA)"), (n("1.5"), Some(n("0"))));
        assert_eq!(read("c001.1 (one shot)"), (n("1.1"), Some(n("0"))));
        assert_eq!(read("c001x1 (c001.10)"), (n("1.10"), None));
        assert_eq!(read("c001 (volume)"), (n("1"), Some(n("0"))));
        assert_eq!(read("c001"), (n("1"), None));
    }

    #[test]
    fn chapter_pattern_with_publisher() {
        let pattern = ChapterPattern::new("Real Manga", Some("Kodansha")).unwrap();
        let plain = "[dig] [Kodansha Comics] [nao]";
        let titled = "[dig] [Introduction] [Kodansha Comics] [nao]";
        let dash = "[raw-d] [Kodansha] [nao]";
        let titled_dash = "[raw-d] [Introduction] [Kodansha] [nao]";
        let (split, both) = ("c001x1 (v01)", "c001x1 (c000.1) (v01)");
        for (middle, end) in [
            ("c001 (v01) - p001", plain),
            ("c001 (v01) - p001-002", titled),
            ("c001 (v01) - p003", dash),
            ("c001 (v01) - p004", titled_dash),
            ("c001 (OShot) - p001", plain),
            (&format!("{split} - p001"), plain),
            (&format!("{both} - p001"), plain),
            (&format!("{both} - p001-002"), titled),
            (&format!("{both} - p001-002"), dash),
            (&format!("{both} - p001-002"), titled_dash),
        ] {
            let name = format!("Real Manga - {middle} {end}");
            assert!(pattern.parse(&name).is_some(), "{name}");
        }

        let title = |end: &str| {
            let name = format!("Real Manga - c001 (v01) - p001-002 {end}");
            pattern.parse(&name).map(|chapter| chapter.title)
        };
        let introduction = Some(Some("Introduction".to_owned()));
        assert_eq!(title("[dig] [Kodansha Comics] [nao]"), Some(None));
        assert_eq!(title("[dig] [] [Kodansha] [nao]"), Some(None));
        assert_eq!(
            title("[dig] [Introduction] [Kodansha Comics] [nao]"),
            introduction
        );
        assert_eq!(title("[raw-d] [Kodansha] [nao]"), Some(None));
        assert_eq!(
            title("[raw-d] [Introduction] [Kodansha] [nao]"),
            introduction
        );
        assert_eq!(title("[dig] [Seven Seas] [nao]"), None);
        assert_eq!(title("[dig] [Introduction] [Seven Seas] [nao]"), None);

        let unknown = ChapterPattern::new("Real Manga", Some("")).unwrap();
        let name = "Real Manga - c001 - p001 [dig] [T] [Unknown Publisher] [nao]";
        assert_eq!(unknown.parse(name).unwrap().title.as_deref(), Some("T"));
    }

    fn folder(middle: &str, publisher: Option<&str>) -> String {
        let pattern = ChapterPattern::new("T", publisher).unwrap();
        let tail = publisher
            .map(|p| format!(" [dig] [{p}]"))
            .unwrap_or_default();
        let chapter = pattern
            .parse(&format!("T - {middle} - p001{tail}"))
            .unwrap();
        create_chapter(&chapter, publisher.is_some())
    }

    #[test]
    fn chapter_folders() {
        assert_eq!(folder("c001", None), "001");
        assert_eq!(folder("c001 (v01)", None), "01.001");
        assert_eq!(folder("c001 (OShot)", None), "00.001");
        assert_eq!(folder("c001 (v01x1)", None), "01.5.001");
        assert_eq!(folder("c001x1", None), "001.5");
        assert_eq!(folder("c001.1", None), "001.1");
        assert_eq!(folder("c001x1 (v01)", None), "01.001.5");
        assert_eq!(folder("c001x1 (v01x1)", None), "01.5.001.5");
        assert_eq!(folder("c001 (c001.1)", None), "001.1");
        assert_eq!(folder("c001 (c001.1) (v01)", None), "01.001.1");
        assert_eq!(folder("c001 (c001.1) (v01x1)", None), "01.5.001.1");
        assert_eq!(folder("c001x1", Some("P")), "001.5 - Extra 1");
        assert_eq!(folder("c001.6", Some("P")), "001.6 - Extra 2");
        // Parts of a split chapter are not extras.
        assert_eq!(folder("c001.1", Some("P")), "001.1");
        assert_eq!(folder("c001x2 (c001.3)", Some("P")), "001.3");

        let titled = |title: &str| {
            let chapter = ChapterName {
                number: n("1"),
                volume: None,
                title: Some(title.to_owned()),
            };
            create_chapter(&chapter, false)
        };
        assert_eq!(titled("Test"), "001 - Test");
        assert_eq!(titled("Test]"), "001 - Test");
        assert_eq!(titled("Part [1]"), "001 - Part [1]");
    }

    #[test]
    fn actual_chapter_numbers() {
        assert_eq!(actual_or_fallback(Some("2"), n("1")), n("2"));
        assert_eq!(actual_or_fallback(None, n("1")), n("1"));
        assert_eq!(actual_or_fallback(Some("xxxx"), n("2")), n("2"));
        assert_eq!(actual_or_fallback(Some("2.5"), n("1")), n("2.5"));
        assert_eq!(actual_or_fallback(Some("2.x"), n("1")), n("1"));
    }

    #[test]
    fn page_names() {
        let read = |name| parse_page_name(name).map(|page| (page.text, page.first, page.last));
        assert_eq!(read("Real Manga - v01 - p000"), Some(("000", 0, None)));
        assert_eq!(read("Real Manga - p000"), Some(("000", 0, None)));
        assert_eq!(read("Real Manga - v01 - x000"), None);
        assert_eq!(read("test - p001"), Some(("001", 1, None)));
        assert_eq!(read("test - p001 - thing"), Some(("001", 1, None)));
        assert_eq!(read("p001-002 - thing"), Some(("001-002", 1, Some(2))));
        assert_eq!(read("What even is this format"), None);
        assert_eq!(read("Title - p001 [dig] [Group2]"), Some(("001", 1, None)));
        assert_eq!(read("x - p1000"), Some(("1000", 1000, None)));
        assert_eq!(read("x - p0001-0002"), Some(("0001-0002", 1, Some(2))));
        assert_eq!(read("x - p005-003"), None);
        assert_eq!(read("x - p4294967296"), None);
        assert_eq!(read("x - p١"), None);
        assert_eq!(read("clip2.png"), None);

        let page = parse_page_name("A - p001- [x].png").unwrap();
        assert_eq!(
            (page.prefix, page.text, page.suffix),
            ("A - ", "001", "- [x].png")
        );
    }

    #[test]
    fn comic_names() {
        let read =
            |name| parse_comic_name(name).map(|comic| (comic.title, comic.volume, comic.page.text));
        assert_eq!(
            read("Real Manga - v01 - p000"),
            Some(("Real Manga", Some(v("1")), "000"))
        );
        assert_eq!(read("Real Manga - p000"), Some(("Real Manga", None, "000")));
        assert_eq!(read("Real Manga - v01 - x000"), None);
        assert_eq!(read("What even is this format"), None);
        assert_eq!(read(" - p000"), None);
        assert_eq!(
            read("A - v01.5 - p001-002.png"),
            Some(("A", Some(v("1.5")), "001-002"))
        );
        assert_eq!(
            read("A - v01x1 - p1000 [Group2]"),
            Some(("A", Some(v("1.5")), "1000"))
        );
        assert_eq!(
            read("A - v01-02 - p003"),
            Some(("A", Some(v("1-2")), "003"))
        );
        assert_eq!(read("A - v02-01 - p003"), None);
    }

    #[test]
    fn safe_names() {
        assert_eq!(secure_filename("test"), "test");
        assert_eq!(secure_filename("test: test"), "test： test");
        assert_eq!(secure_filename("te\0st\n"), "test");
        assert_eq!(secure_filename("test: test 🤔"), "test： test _");
        assert_eq!(secure_filename(r#"/<>"\?*|#"#), "／＜＞”＼？⋆｜#");
    }

    #[test]
    fn names_are_found_however_they_were_written() {
        let title = "Fate/Zero: #1 Cafe\u{301} 🤔";
        let volumes = VolumePattern::new(title, Some("nao")).unwrap();
        let chapters = ChapterPattern::new(title, Some("A/B")).unwrap();
        for written in [
            // Linux and macOS, Windows, and the Python version.
            "Fate／Zero: #1 Café 🤔",
            "Fate／Zero： #1 Cafe\u{301} _",
            "Fate／Zero： 1 Café _",
        ] {
            for credit in ["[nao]", "(nao)", "{nao}"] {
                let name = format!("{written} v01-02 (2026) (Digital) {credit}");
                assert_eq!(volumes.parse(&name), Some(v("1-2")), "{name}");
            }
            let name = format!("{written} - c001 (v01) - p001 [dig] [A／B] [nao]");
            assert!(chapters.parse(&name).is_some(), "{name}");
        }
        assert!(volumes.parse("Fate Zero: #1 Café 🤔 v01 [nao]").is_none());
    }

    #[test]
    fn release_file_names() {
        let expected = if cfg!(windows) {
            "a／b： #1？"
        } else {
            "a／b: #1?"
        };
        assert_eq!(release_filename("a/b: #1?\0"), expected);
    }

    #[test]
    fn titles() {
        assert_eq!(clean_title("test"), "test");
        assert_eq!(clean_title("test [test]"), "test [test");
        assert_eq!(clean_title(""), "");
        for name in ["oneshot", "oshot", "NA", "ONE SHOT", "One-Shot"] {
            assert!(is_oneshot(name), "{name}");
        }
        assert!(!is_oneshot("test"));
    }

    #[test]
    fn written_names_read_back() {
        let series = "Re*Zero (Digital) - c0?";
        let chapters: Vec<Number> = std::iter::once("7".to_owned())
            .chain((0..=12).map(|decimal| format!("7.{decimal}")))
            .map(|text| n(&text))
            .collect();
        let volumes = ["", "2", "2.1", "2.5", "2.10", "1-2", "1.5-2"]
            .map(|text| (!text.is_empty()).then(|| v(text)));
        let titles = [
            None,
            Some("Title"),
            Some("Part [1]"),
            Some("[A] B [C]"),
            Some("A - Day (v2)"),
        ];
        let pattern = ChapterPattern::new(series, Some("Real Publisher")).unwrap();
        let plain = ChapterPattern::new(series, None).unwrap();

        for &chapter in &chapters {
            let sibling = [n("7.1"), chapter];
            let late = [n("7.5"), chapter];
            for volume in volumes {
                let expected = match volume {
                    None => n("0"),
                    Some(Volume::Single(number) | Volume::Omnibus(number, _)) => number,
                };
                for publication in &MANGA_PUBLICATION_TYPES {
                    for title in titles {
                        for (extra, quality, revision, page, release) in [
                            (None, None, None, "000", &[][..]),
                            (Some("Cover"), Some("HQ"), Some(2), "001-002", &sibling[..]),
                            (Some("Cover"), None, Some(2), "1000", &late[..]),
                            (None, Some("LQ"), None, "0001-0002", &chapters[..]),
                        ] {
                            let mut image = image("7", title, page);
                            image.title = series;
                            image.chapter = chapter;
                            image.chapters = release;
                            image.volume = volume;
                            image.publication = publication;
                            image.extra_metadata = extra;
                            image.image_quality = quality;
                            image.revision = revision;
                            let name = written(&image) + ".png";

                            let read = plain.parse(&name).unwrap_or_else(|| panic!("{name}"));
                            assert_eq!(
                                (read.number, read.volume),
                                (chapter, Some(expected)),
                                "{name}"
                            );
                            assert_eq!(parse_page_name(&name).unwrap().text, page, "{name}");

                            // Without a tag, the title cannot be told apart from extra text.
                            if publication.image.is_empty() {
                                assert_eq!(pattern.parse(&name), None, "{name}");
                                continue;
                            }
                            let read = pattern.parse(&name).unwrap_or_else(|| panic!("{name}"));
                            assert_eq!(
                                (read.number, read.volume),
                                (chapter, Some(expected)),
                                "{name}"
                            );
                            assert_eq!(read.title.as_deref(), title, "{name}");
                            let folder = create_chapter(&read, true);
                            if let Some(title) = title {
                                assert!(folder.ends_with(&format!(" - {title}")), "{folder}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn written_volumes_read_back() {
        let pattern = VolumePattern::new("Test Title", Some("nao")).unwrap();
        for volume in ["1", "1.0", "1.1", "1.5", "1.10", "100", "1-2", "1.5-12"].map(v) {
            let text = format_volume_text(Some(volume), None, false, "x").unwrap();
            let name = format_archive_filename(&archive(DIGITAL, Some(&text))) + ".cbz";
            assert_eq!(pattern.parse(&name), Some(volume), "{name}");
        }
    }

    #[test]
    fn chapters_never_share_a_name() {
        let all: Vec<Number> = std::iter::once("1".to_owned())
            .chain((0..=12).map(|decimal| format!("1.{decimal}")))
            .chain(["2".to_owned(), "2.1".to_owned()])
            .map(|text| n(&text))
            .collect();
        // The whole release, then one that only has extras.
        let extras: Vec<Number> = (5..=12).map(|decimal| n(&format!("1.{decimal}"))).collect();
        for release in [all, extras] {
            let mut images = BTreeSet::new();
            let mut archives = BTreeSet::new();
            for &chapter in &release {
                let mut page = image("1", None, "000");
                page.chapter = chapter;
                page.chapters = &release;
                assert!(images.insert(written(&page)), "{chapter}");
                for separator in ["x", "#", "."] {
                    let text = format_volume_text(None, Some(chapter), false, separator);
                    let name = format_archive_filename(&archive(DIGITAL, text.as_deref()));
                    assert!(archives.insert((separator, name)), "{chapter}");
                }
            }
        }
    }
}
