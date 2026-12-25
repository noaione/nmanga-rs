//! Splitting a volume into chapter archives, and merging archives back together.
//!
//! Everything is worked out before the first file is written. Then one output is written at a
//! time, so a failure leaves finished chapters and never a half of one.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::archive::{
    ARCHIVE_EXTENSIONS, ArchiveError, Image, Source, collect_all_comics, is_archive, natural_cmp,
};
use crate::cancel::{CancelToken, Cancelled};
use crate::export::{ExportError, ExportFormat, Exporter};
use crate::naming::{
    ChapterName, ChapterPattern, PatternError, VolumePattern, create_chapter, parse_page_name,
    release_filename,
};
use crate::number::{ChapterRange, Volume, format_volume_text};
use crate::rename::fold;

/// The pages are compressed already, and only get 2% smaller for ten times the time.
const COMPRESSION_LEVEL: u8 = 0;

/// The most pages an open ended chapter is checked over, so a page named `p4000000000` cannot use
/// up the memory.
const MAX_OPEN_PAGES: u32 = 100_000;

/// Progress and warnings of a split or a merge. Every method is optional, and `()` does nothing at
/// all.
pub trait ChapterObserver {
    fn chapter_started(&mut self, _chapter: &str) {}
    fn chapter_finished(&mut self, _chapter: &str, _path: &Path) {}
    /// Its file already exists.
    fn chapter_skipped(&mut self, _chapter: &str) {}
    /// No chapter range has this page, so it is left out.
    fn page_unassigned(&mut self, _page: u32, _file_name: &str) {}
    /// A merge is about to read this archive.
    fn archive_started(&mut self, _path: &Path) {}
    fn archive_finished(&mut self, _path: &Path) {}
    /// The merge worked, but this archive could not be deleted.
    fn archive_not_deleted(&mut self, _path: &Path, _error: &io::Error) {}
}

impl ChapterObserver for () {}

/// A file name no page number can be read from.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "cannot read a page number from {0:?}, or its range ends before it starts. Rename it like \
     `001`, `p001` or `p001-002`, or give a page pattern or a custom mapping"
)]
pub struct PageNumberError(pub String);

/// Why writing stopped part way.
#[derive(Debug, thiserror::Error)]
pub enum Stop {
    #[error("cancelled")]
    Cancelled(#[from] Cancelled),
    #[error(transparent)]
    Source(#[from] ArchiveError),
    #[error(transparent)]
    Output(#[from] ExportError),
}

/// Why a split or a merge did not happen, or did not finish.
///
/// Every variant except [`ChapterError::Stopped`] and [`ChapterError::NotMerged`] is found before
/// anything is written.
#[derive(Debug, thiserror::Error)]
pub enum ChapterError {
    #[error("at least one chapter range is required")]
    NoChapters,
    #[error("cannot use the page pattern: {0}")]
    PagePattern(#[from] regex::Error),
    #[error(
        "the page pattern {0:?} needs a capture group around the page number, and a second one \
         for spreads"
    )]
    NoCaptureGroup(String),
    #[error(transparent)]
    NamePattern(#[from] PatternError),
    #[error("{0}. Nothing was written")]
    Archive(#[from] ArchiveError),
    #[error("{}: {error}. Nothing was written", path.display())]
    PageNumber {
        path: PathBuf,
        #[source]
        error: PageNumberError,
    },
    #[error(
        "{}: cannot find the chapter of {name:?}. Nothing was written. Rename the page like \
         `Title - c001 (v01) - p001`, or check the title and publisher",
        path.display()
    )]
    Unmatched { path: PathBuf, name: String },
    #[error(
        "two chapters would be written to {0:?}. Nothing was written. Give them different \
         numbers or titles"
    )]
    SameChapterFile(String),
    #[error(
        "{} holds more than one page named {name:?}. Nothing was written. Unpack it and rename \
         them, or a page would be lost",
        path.display()
    )]
    SamePageName { path: PathBuf, name: String },
    #[error(
        "a chapter would replace its own source {}. Nothing was written. Choose another output \
         folder",
        .0.display()
    )]
    ReplacesSource(PathBuf),
    #[error(
        "{} holds no volume of this series. Nothing was written. Check the title and the ripper \
         credit",
        .0.display()
    )]
    NoVolumes(PathBuf),
    #[error(
        "{} and {} are both {volume}. Nothing was written. Move one of them away",
        first.display(),
        second.display()
    )]
    SameVolume {
        volume: String,
        first: PathBuf,
        second: PathBuf,
    },
    #[error("at least two archives are needed to merge. Nothing was written")]
    TooFewArchives,
    #[error("{} is a folder. Nothing was written. Give archive files", .0.display())]
    NotAnArchive(PathBuf),
    #[error("{} is given more than once. Nothing was written. List it once", .0.display())]
    SameArchive(PathBuf),
    #[error(
        "{} holds no images, and merging would delete it. Nothing was written. Leave it out",
        .0.display()
    )]
    NoImages(PathBuf),
    #[error("{} is a folder. Nothing was written. Give the output a file name", .0.display())]
    OutputIsFolder(PathBuf),
    #[error(
        "{} already exists. Nothing was merged. Move it away, or give another output",
        .0.display()
    )]
    OutputExists(PathBuf),
    /// `written` holds the chapters that are complete and stay.
    #[error("{cause}. {}", kept(written))]
    Stopped {
        #[source]
        cause: Stop,
        written: Vec<PathBuf>,
    },
    #[error("{0}. Nothing was merged, and every archive is as it was")]
    NotMerged(#[source] Stop),
}

fn kept(written: &[PathBuf]) -> String {
    if written.is_empty() {
        return "No chapter was written".to_owned();
    }
    let names: Vec<String> = written.iter().map(|p| p.display().to_string()).collect();
    format!(
        "These chapters were written and are kept: {}. Run it again for the rest",
        names.join(", ")
    )
}

/// The page on an image, or the two pages of a spread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageSpan {
    pub first: u32,
    /// The other page of a spread.
    pub last: Option<u32>,
}

/// How page numbers are read from file names. The default reads `p001`, `p001-002`, `001` and
/// `001-002`.
#[derive(Debug, Clone, Default)]
pub struct PageRules {
    custom: Vec<(String, u32)>,
    pattern: Option<Regex>,
}

impl PageRules {
    /// A name holding a fragment of `custom` is that page, and the first fragment wins.
    ///
    /// The first two groups of `pattern` are the page and the other page of a spread. It replaces
    /// the `p001` detection.
    pub fn new(custom: Vec<(String, u32)>, pattern: Option<&str>) -> Result<Self, ChapterError> {
        let pattern = pattern.map(Regex::new).transpose()?;
        if let Some(pattern) = &pattern
            && pattern.captures_len() < 2
        {
            return Err(ChapterError::NoCaptureGroup(pattern.as_str().to_owned()));
        }
        Ok(Self { custom, pattern })
    }

    /// Read the pages of a file name without its extension.
    pub fn extract_page_num(&self, stem: &str) -> Result<PageSpan, PageNumberError> {
        if let Some(&(_, first)) = self.custom.iter().find(|(part, _)| stem.contains(part)) {
            return Ok(PageSpan { first, last: None });
        }
        let span = match &self.pattern {
            Some(pattern) => match pattern.captures(stem) {
                Some(found) => {
                    let group = |index| found.get(index).map_or("", |group| group.as_str());
                    bare_page_num(&format!("{}-{}", group(1), group(2)))
                }
                None => bare_page_num(stem),
            },
            None => match parse_page_name(&stem.replace('~', "-")) {
                Some(page) => Some(PageSpan {
                    first: page.first,
                    last: page.last,
                }),
                None => bare_page_num(stem),
            },
        };
        span.filter(|span| span.last.is_none_or(|last| last >= span.first))
            .ok_or_else(|| PageNumberError(stem.to_owned()))
    }
}

/// `003`, or a spread such as `003-004` with anything after it.
fn bare_page_num(text: &str) -> Option<PageSpan> {
    static BARE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([0-9]+)(?:[-~]([0-9]+))?").expect("fixed pattern"));

    let text = text.strip_suffix('-').unwrap_or(text).trim();
    let found = BARE.captures(text)?;
    let first = found[1].parse().ok()?;
    let last = match found.get(2) {
        Some(last) => Some(last.as_str().parse().ok()?),
        None if found[0].len() == text.len() => None,
        None => return None,
    };
    Some(PageSpan { first, last })
}

/// One image of a source and the pages on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourcePage {
    /// The position in [`Source::images`].
    pub index: usize,
    pub file_name: String,
    pub page: PageSpan,
}

fn source_pages(
    path: &Path,
    images: &[Image],
    rules: &PageRules,
) -> Result<Vec<SourcePage>, ChapterError> {
    let page = |(index, image): (usize, &Image)| {
        Ok(SourcePage {
            index,
            file_name: image.file_name.clone(),
            page: rules.extract_page_num(&image.stem).map_err(|error| {
                ChapterError::PageNumber {
                    path: path.to_path_buf(),
                    error,
                }
            })?,
        })
    };
    images.iter().enumerate().map(page).collect()
}

/// List the images of a folder or archive with their pages, without writing anything.
pub fn collect_source_pages(
    path: &Path,
    rules: &PageRules,
) -> Result<Vec<SourcePage>, ChapterError> {
    source_pages(path, &Source::open(path)?.images(), rules)
}

/// Whether `page` belongs to `chapter`. An open ended chapter has every page from its first one.
fn owns(chapter: &ChapterRange, page: u32) -> bool {
    match (chapter.is_single, chapter.pages.first()) {
        (true, Some(&first)) => page >= first,
        _ => chapter.pages.contains(&page),
    }
}

/// The first chapter that has `page`.
pub fn find_chapter_for_page(chapters: &[ChapterRange], page: u32) -> Option<&ChapterRange> {
    chapters.iter().find(|chapter| owns(chapter, page))
}

/// What is wrong with a set of chapter ranges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangeCoverage {
    /// The first page of every image a split would leave out.
    pub unassigned_pages: Vec<u32>,
    pub overlapping_pages: Vec<u32>,
    /// Pages in a range that the source does not have.
    pub out_of_bounds_pages: Vec<u32>,
}

impl RangeCoverage {
    pub fn ok(&self) -> bool {
        *self == Self::default()
    }
}

/// Check chapter ranges against the images of a source. A spread has both of its pages.
pub fn validate_source_coverage(chapters: &[ChapterRange], pages: &[SourcePage]) -> RangeCoverage {
    let present: BTreeSet<u32> = pages
        .iter()
        .flat_map(|page| [Some(page.page.first), page.page.last])
        .flatten()
        .collect();

    let mut claims = BTreeMap::<u32, usize>::new();
    for chapter in chapters {
        let claimed: BTreeSet<u32> = match (chapter.is_single, chapter.pages.first()) {
            (true, Some(&first)) => {
                // A chapter that starts past the end still claims its first page, to report it.
                let largest = present.last().copied().unwrap_or(first);
                (first..=largest.clamp(first, first.saturating_add(MAX_OPEN_PAGES))).collect()
            }
            _ => chapter.pages.iter().copied().collect(),
        };
        for page in claimed {
            *claims.entry(page).or_default() += 1;
        }
    }

    let unassigned: BTreeSet<u32> = pages
        .iter()
        .map(|page| page.page.first)
        .filter(|&page| find_chapter_for_page(chapters, page).is_none())
        .collect();
    RangeCoverage {
        unassigned_pages: unassigned.into_iter().collect(),
        overlapping_pages: claims
            .iter()
            .filter(|&(_, &count)| count > 1)
            .map(|(&page, _)| page)
            .collect(),
        out_of_bounds_pages: claims
            .into_keys()
            .filter(|page| !present.contains(page))
            .collect(),
    }
}

/// Whether the images come from more than one folder of their archive. Only the last part of a name is
/// kept, so what kept those apart and in order is lost.
fn mixes_folders<'a>(images: impl IntoIterator<Item = &'a Image>) -> bool {
    let mut folders = images
        .into_iter()
        .map(|image| image.name.strip_suffix(&image.file_name));
    let first = folders.next();
    folders.any(|folder| Some(folder) != first)
}

/// Whether readers, which sort by name, show the images in this order.
fn sorts_in_order<'a>(images: impl IntoIterator<Item = &'a Image>) -> bool {
    images
        .into_iter()
        .map(|image| fold(&image.file_name))
        .is_sorted_by(|a, b| natural_cmp(a, b).is_lt())
}

/// Puts the position of a page, out of `total`, in front of its name.
fn number_page(image: &mut Image, position: usize, total: usize) {
    let width = total.to_string().len().max(3);
    image.file_name = format!("{position:0width$}-{}", image.file_name);
}

/// The name of a chapter archive without its extension, such as `01-02.005 - Title`.
///
/// The volume of the chapter wins over `volume`. The result is not safe as a file name.
pub fn build_chapter_archive_name(chapter: &ChapterRange, volume: Option<Volume>) -> String {
    let name = create_chapter(
        &ChapterName {
            number: chapter.number,
            volume: None,
            title: chapter.name.clone(),
        },
        false,
    );
    // `ChapterName` has no omnibus volume, so the volume goes in front here.
    match format_volume_text(chapter.volume.or(volume), None, false, ".") {
        Some(volume) => format!("{}.{name}", volume.trim_start_matches('v')),
        None => name,
    }
}

/// How a split writes.
#[derive(Debug, Clone, Default)]
pub struct SplitOptions {
    /// Replace chapters that exist, instead of skipping them.
    pub overwrite: bool,
    /// Asked before every page. Chapters that are complete stay.
    pub cancel: CancelToken,
}

/// What a split did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SplitReport {
    pub created: Vec<PathBuf>,
    /// The names of the chapters whose file already exists.
    pub skipped: Vec<String>,
    /// Images outside every chapter range.
    pub unassigned: Vec<SourcePage>,
    /// The images that were written.
    pub pages_assigned: usize,
    pub pages_total: usize,
    /// The chapters whose pages got a number in front, because they come from several folders and
    /// their names sort in another order than their pages.
    pub numbered: Vec<String>,
}

/// Split a folder or archive into chapter CBZs by page ranges.
///
/// An image goes to the first chapter that has its first page. `volume` is for the chapters
/// without one of their own.
pub fn split_chapters(
    path: &Path,
    output_dir: &Path,
    chapters: &[ChapterRange],
    volume: Option<Volume>,
    rules: &PageRules,
    options: &SplitOptions,
    observer: &mut dyn ChapterObserver,
) -> Result<SplitReport, ChapterError> {
    if chapters.is_empty() {
        return Err(ChapterError::NoChapters);
    }
    let mut source = Source::open(path)?;
    let mut images = source.images().to_vec();
    let pages = source_pages(path, &images, rules)?;

    let mut assigned = vec![Vec::new(); chapters.len()];
    let mut report = SplitReport {
        pages_total: pages.len(),
        ..SplitReport::default()
    };
    for page in pages {
        match chapters.iter().position(|c| owns(c, page.page.first)) {
            Some(chapter) => assigned[chapter].push(page),
            None => {
                observer.page_unassigned(page.page.first, &page.file_name);
                report.unassigned.push(page);
            }
        }
    }
    let names = chapters
        .iter()
        .map(|chapter| build_chapter_archive_name(chapter, volume));
    for (name, pages) in names.clone().zip(&mut assigned) {
        if !mixes_folders(pages.iter().map(|page| &images[page.index])) {
            continue;
        }
        pages.sort_by_key(|page| page.page.first);
        // Two pages of one name stay as they are and are refused below, as the ranges were most
        // likely meant for one of the folders.
        let distinct: HashSet<String> = pages.iter().map(|page| fold(&page.file_name)).collect();
        if distinct.len() == pages.len()
            && !sorts_in_order(pages.iter().map(|page| &images[page.index]))
        {
            for (position, page) in (1..).zip(&*pages) {
                number_page(&mut images[page.index], position, pages.len());
            }
            report.numbered.push(name);
        }
    }
    let planned: Vec<(String, Vec<&Image>)> = names
        .zip(&assigned)
        .map(|(name, pages)| (name, pages.iter().map(|page| &images[page.index]).collect()))
        .collect();
    write_chapters(
        &mut source,
        path,
        output_dir,
        &planned,
        options,
        observer,
        report,
    )
}

/// Split one volume into chapter CBZs by the names of its pages, such as
/// `Title - c001 (v01) - p001`.
///
/// Give `publisher` to read the chapter titles, see [`ChapterPattern::new`].
pub fn split_by_names(
    path: &Path,
    output_dir: &Path,
    title: &str,
    publisher: Option<&str>,
    options: &SplitOptions,
    observer: &mut dyn ChapterObserver,
) -> Result<SplitReport, ChapterError> {
    let pattern = ChapterPattern::new(title, publisher)?;
    let mut source = Source::open(path)?;
    let images = source.images();

    let planned = chapters_by_name(path, &images, &pattern, publisher.is_some())?;
    let report = SplitReport {
        pages_total: images.len(),
        ..SplitReport::default()
    };
    write_chapters(
        &mut source,
        path,
        output_dir,
        &planned,
        options,
        observer,
        report,
    )
}

/// Everything [`split_by_names`] can find wrong before it writes, so that a whole series can be
/// checked before the first volume of it is split.
pub fn check_split_by_names(
    path: &Path,
    output_dir: &Path,
    title: &str,
    publisher: Option<&str>,
) -> Result<(), ChapterError> {
    let pattern = ChapterPattern::new(title, publisher)?;
    let images = Source::open(path)?.images();
    let chapters = chapters_by_name(path, &images, &pattern, publisher.is_some())?;
    chapter_targets(path, output_dir, &chapters, false)?;
    Ok(())
}

fn chapters_by_name<'a>(
    path: &Path,
    images: &'a [Image],
    pattern: &ChapterPattern,
    has_publisher: bool,
) -> Result<Vec<(String, Vec<&'a Image>)>, ChapterError> {
    let mut chapters: Vec<(String, Vec<&Image>)> = Vec::new();
    for image in images {
        let Some(found) = pattern.parse(&image.file_name) else {
            return Err(ChapterError::Unmatched {
                path: path.to_path_buf(),
                name: image.name.clone(),
            });
        };
        let name = create_chapter(&found, has_publisher);
        match chapters.iter_mut().find(|(other, _)| *other == name) {
            Some((_, pages)) => pages.push(image),
            None => chapters.push((name, vec![image])),
        }
    }
    Ok(chapters)
}

/// A chapter that has pages, its file and those pages.
type Target<'a, 'b> = (&'a String, PathBuf, &'a Vec<&'b Image>);

/// Where each chapter goes, refusing what would lose a page.
fn chapter_targets<'a, 'b>(
    path: &Path,
    output_dir: &Path,
    chapters: &'a [(String, Vec<&'b Image>)],
    overwrite: bool,
) -> Result<Vec<Target<'a, 'b>>, ChapterError> {
    let mut files = HashSet::new();
    let mut planned = Vec::new();
    for (name, pages) in chapters {
        let file = format!("{}.cbz", release_filename(name));
        if !files.insert(fold(&file)) {
            return Err(ChapterError::SameChapterFile(file));
        }
        let mut names = HashSet::new();
        if let Some(page) = pages.iter().find(|p| !names.insert(fold(&p.file_name))) {
            return Err(ChapterError::SamePageName {
                path: path.to_path_buf(),
                name: page.file_name.clone(),
            });
        }
        let target = output_dir.join(file);
        if overwrite && target.exists() && file_id(&target).ok() == file_id(path).ok() {
            return Err(ChapterError::ReplacesSource(target));
        }
        if !pages.is_empty() {
            planned.push((name, target, pages));
        }
    }
    Ok(planned)
}

fn write_chapters(
    source: &mut Source,
    path: &Path,
    output_dir: &Path,
    chapters: &[(String, Vec<&Image>)],
    options: &SplitOptions,
    observer: &mut dyn ChapterObserver,
    mut report: SplitReport,
) -> Result<SplitReport, ChapterError> {
    let planned = chapter_targets(path, output_dir, chapters, options.overwrite)?;

    for (name, target, pages) in planned {
        if !options.overwrite && target.is_file() {
            observer.chapter_skipped(name);
            report.skipped.push(name.clone());
            continue;
        }
        observer.chapter_started(name);
        if let Err(cause) = write_chapter(source, &target, pages, &options.cancel) {
            return Err(ChapterError::Stopped {
                cause,
                written: report.created,
            });
        }
        observer.chapter_finished(name, &target);
        report.pages_assigned += pages.len();
        report.created.push(target);
    }
    report
        .numbered
        .retain(|name| !report.skipped.contains(name));
    Ok(report)
}

fn write_chapter(
    source: &mut Source,
    target: &Path,
    pages: &[&Image],
    cancel: &CancelToken,
) -> Result<(), Stop> {
    let mut exporter = Exporter::new(target, ExportFormat::Cbz, COMPRESSION_LEVEL, "")?;
    for image in pages {
        cancel.check()?;
        exporter.add_bytes(&image.file_name, &source.read(image)?)?;
    }
    exporter.finish()?;
    Ok(())
}

/// What is equal for two paths to one file. Canonical paths are not enough on macOS, where they
/// keep whatever letter case was typed.
#[cfg(unix)]
fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = fs::metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
fn file_id(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// A source of `autosplit` and where its chapters go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeSource {
    pub path: PathBuf,
    /// `v01` next to the archive, or in the series folder.
    pub output_dir: PathBuf,
    pub volume: Volume,
    /// `false` when the volume was not read from the name.
    pub matched: bool,
}

/// Find the volumes of a series: `path` is one archive, or a folder of archives and folders.
///
/// One archive whose name does not match is volume 0. With `oneshot`, everything with images in
/// the folder is numbered from 0.
pub fn find_volumes(
    path: &Path,
    title: &str,
    limit_credit: Option<&str>,
    oneshot: bool,
) -> Result<Vec<VolumeSource>, ChapterError> {
    let pattern = VolumePattern::new(title, limit_credit)?;
    let read = |path: &Path| {
        path.file_name()
            .and_then(|name| pattern.parse(&name.to_string_lossy()))
    };
    let numbered = |number: usize| -> Volume { number.to_string().parse().expect("digits") };
    let found = |path: PathBuf, dir: &Path, volume, matched| {
        let folder = format_volume_text(Some(volume), None, false, ".").unwrap_or_default();
        VolumeSource {
            path,
            output_dir: dir.join(folder),
            volume,
            matched,
        }
    };

    if is_archive(path) {
        let dir = path.parent().unwrap_or(Path::new(""));
        let volume = read(path);
        let matched = volume.is_some();
        let volume = volume.unwrap_or_else(|| numbered(0));
        return Ok(vec![found(path.to_path_buf(), dir, volume, matched)]);
    }

    let mut volumes: Vec<VolumeSource> = Vec::new();
    for comic in collect_all_comics(path)? {
        let volume = if oneshot {
            // The folders an earlier run made hold no images, and must not shift the numbers.
            if Source::open(&comic)?.images().is_empty() {
                continue;
            }
            numbered(volumes.len())
        } else {
            let Some(volume) = read(&comic) else {
                continue;
            };
            volume
        };
        let source = found(comic, path, volume, !oneshot);
        if let Some(other) = volumes.iter().find(|other| other.volume == volume) {
            return Err(ChapterError::SameVolume {
                volume: format_volume_text(Some(volume), None, false, ".").unwrap_or_default(),
                first: other.path.clone(),
                second: source.path,
            });
        }
        volumes.push(source);
    }
    if volumes.is_empty() {
        return Err(ChapterError::NoVolumes(path.to_path_buf()));
    }
    Ok(volumes)
}

/// What a merge did.
#[derive(Debug)]
pub struct MergeReport {
    pub output: PathBuf,
    pub pages: usize,
    /// Names clashed or would sort in another order, so every page got a number in front: its own if
    /// an archive has folders that matter, or else the one of its archive.
    pub renamed: bool,
    /// Archives that are still there although they should be gone.
    pub not_deleted: Vec<(PathBuf, io::Error)>,
}

/// Merge archives into one CBZ, then delete them.
///
/// The output takes the place of the first archive, as a `.cbz`, or goes to `output` with `.cbz`
/// added if it is missing. It may replace one of the archives, but no other file. No archive is
/// deleted unless the output is complete and on disk, and it can no longer be cancelled then.
pub fn merge_archives(
    archives: &[PathBuf],
    output: Option<&Path>,
    cancel: &CancelToken,
    observer: &mut dyn ChapterObserver,
) -> Result<MergeReport, ChapterError> {
    let [first, _, ..] = archives else {
        return Err(ChapterError::TooFewArchives);
    };
    let output = match output {
        Some(output) => cbz_path(output)?,
        None => match first.extension().and_then(|extension| extension.to_str()) {
            Some(extension) if ["cbz", "zip"].contains(&&*extension.to_lowercase()) => {
                first.clone()
            }
            // The output is a zip, whatever the first archive was.
            Some(_) if has_archive_extension(first) => first.with_extension("cbz"),
            _ => cbz_path(first)?,
        },
    };

    let mut ids = Vec::new();
    let mut plan = Vec::new();
    let mut last_name: Option<String> = None;
    let mut number_archives = false;
    let mut number_pages = false;
    for path in archives {
        if path.is_dir() {
            return Err(ChapterError::NotAnArchive(path.clone()));
        }
        // Closed again right away, or many archives would run out of file handles.
        let images = Source::open(path)?.images().to_vec();
        if images.is_empty() {
            return Err(ChapterError::NoImages(path.clone()));
        }
        let id = file_id(path).map_err(|error| ArchiveError::Open {
            path: path.clone(),
            error,
        })?;
        if ids.contains(&id) {
            return Err(ChapterError::SameArchive(path.clone()));
        }
        ids.push(id);

        let folders_matter = mixes_folders(&images) && !sorts_in_order(&images);
        number_pages |= folders_matter;
        let mut names = HashSet::new();
        for image in &images {
            // A number per archive cannot keep two pages of one archive apart.
            if !names.insert(fold(&image.file_name)) && !folders_matter {
                return Err(ChapterError::SamePageName {
                    path: path.clone(),
                    name: image.file_name.clone(),
                });
            }
        }
        // Readers sort by name, so each archive has to come after the one before it.
        let mut names: Vec<String> = names.into_iter().collect();
        names.sort_by(|a, b| natural_cmp(a, b));
        number_archives |= last_name.is_some_and(|last| natural_cmp(&last, &names[0]).is_ge());
        last_name = names.pop();
        plan.push((path, images));
    }

    // Looked up before the output exists under its name, so this is the file it replaces.
    let replaced = file_id(&output).ok();
    if output.symlink_metadata().is_ok() && !replaced.as_ref().is_some_and(|id| ids.contains(id)) {
        return Err(ChapterError::OutputExists(output));
    }
    let pages = plan.iter().map(|(_, images)| images.len()).sum();
    let width = plan.len().to_string().len().max(2);
    let mut position = 0;
    for (number, (_, images)) in (1..).zip(&mut plan) {
        for image in images {
            position += 1;
            if number_pages {
                number_page(image, position, pages);
            } else if number_archives {
                image.file_name = format!("{number:0width$}-{}", image.file_name);
            }
        }
    }
    write_merged(&plan, &output, cancel, observer).map_err(ChapterError::NotMerged)?;

    // The rename has to reach the disk before the deletions do. Not every file system can sync a
    // folder, and the data itself is synced already, so a failure here is let go.
    #[cfg(unix)]
    {
        let _ = fs::File::open(crate::rename::dir_of(&output)).and_then(|dir| dir.sync_all());
    }

    let mut not_deleted = Vec::new();
    for (path, id) in archives.iter().zip(ids) {
        if replaced.as_ref() == Some(&id) {
            continue;
        }
        if let Err(error) = fs::remove_file(path) {
            observer.archive_not_deleted(path, &error);
            not_deleted.push((path.clone(), error));
        }
    }
    Ok(MergeReport {
        output,
        pages,
        renamed: number_pages || number_archives,
        not_deleted,
    })
}

/// Whether the extension says what kind of archive this is.
fn has_archive_extension(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ARCHIVE_EXTENSIONS
            .iter()
            .any(|name| extension.eq_ignore_ascii_case(name))
    })
}

fn cbz_path(path: &Path) -> Result<PathBuf, ChapterError> {
    let folder = || ChapterError::OutputIsFolder(path.to_path_buf());
    if path.is_dir() {
        return Err(folder());
    }
    let cbz = |extension: &std::ffi::OsStr| extension.eq_ignore_ascii_case("cbz");
    if path.extension().is_some_and(cbz) {
        return Ok(path.to_path_buf());
    }
    // Added, not swapped, or `Title v01.5` would become `Title v01.cbz`.
    let mut name = path.file_name().ok_or_else(folder)?.to_owned();
    name.push(".cbz");
    Ok(path.with_file_name(name))
}

fn write_merged(
    plan: &[(&PathBuf, Vec<Image>)],
    output: &Path,
    cancel: &CancelToken,
    observer: &mut dyn ChapterObserver,
) -> Result<(), Stop> {
    let mut exporter = Exporter::new(output, ExportFormat::Cbz, COMPRESSION_LEVEL, "")?;
    for (path, images) in plan {
        observer.archive_started(path);
        // Dropped before the output is renamed, as Windows cannot replace an open file.
        let mut source = Source::open(path)?;
        for image in images {
            cancel.check()?;
            exporter.add_bytes(&image.file_name, &source.read(image)?)?;
        }
        observer.archive_finished(path);
    }
    exporter.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests;
