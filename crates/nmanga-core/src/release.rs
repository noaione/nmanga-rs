//! Planning the renames of `releases`, `releasesch` and `shiftname`.
//!
//! Nothing here changes a file. Hand the moves to
//! [`apply_rename_order`](crate::rename::apply_rename_order), which also refuses two pages that
//! would get the same name. Only the images of a folder are planned, and they keep their
//! extension.

use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gambaran_kerangka::core::error::ImgSeqError;

use crate::archive::{ArchiveError, Source};
use crate::chapters::find_chapter_for_page;
use crate::naming::{
    ArchiveName, BracketType, ImageName, MangaPublication, PageName, format_archive_filename,
    format_daiz_like_filename, parse_comic_name, parse_page_name, release_filename,
};
use crate::number::{ChapterRange, Number, Volume, format_volume_text};
use crate::rename::Move;

/// Why nothing could be planned.
#[derive(Debug, thiserror::Error)]
pub enum ReleaseError {
    #[error("{} is not a folder", .0.display())]
    NotAFolder(PathBuf),
    #[error(transparent)]
    Folder(#[from] ArchiveError),
    #[error("no images found in {}", .0.display())]
    NoImages(PathBuf),
    #[error(
        "cannot read the page of {} file(s), name them like `{expected}` first:{}",
        files.len(),
        files.iter().map(|file| format!("\n  {}", file.display())).collect::<String>()
    )]
    UnknownNames {
        files: Vec<PathBuf>,
        expected: &'static str,
    },
    #[error("cannot read the size of {}: {error}", path.display())]
    ImageSize { path: PathBuf, error: String },
    #[error("no page is in any of the chapter ranges")]
    NothingInRanges,
}

/// The quality mark of a release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Quality {
    /// Decided for each page from its height.
    #[default]
    Auto,
    Low,
    High,
}

/// The page heights, in pixels, that [`Quality::Auto`] goes by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QualityMapping {
    /// This height and below is `LQ`.
    pub lq: usize,
    /// This height and above is `HQ`.
    pub hq: usize,
}

impl Default for QualityMapping {
    fn default() -> Self {
        Self { lq: 1500, hq: 2000 }
    }
}

/// `HQ`, `LQ`, or nothing for standard quality. `height` is only asked for [`Quality::Auto`].
pub fn quality_suffix<E>(
    quality: Quality,
    mapping: &QualityMapping,
    height: impl FnOnce() -> Result<usize, E>,
) -> Result<Option<&'static str>, E> {
    Ok(match quality {
        Quality::Low => Some("LQ"),
        Quality::High => Some("HQ"),
        Quality::Auto => match height()? {
            height if height >= mapping.hq => Some("HQ"),
            height if height <= mapping.lq => Some("LQ"),
            _ => None,
        },
    })
}

/// [`quality_suffix`] of a file.
pub fn determine_quality_suffix(
    quality: Quality,
    image: &Path,
    mapping: &QualityMapping,
) -> Result<Option<&'static str>, ReleaseError> {
    quality_suffix(quality, mapping, || {
        image_size(image).map(|size| size.height)
    })
}

pub fn image_size(path: &Path) -> Result<ImageSize, ReleaseError> {
    // As stored, without the rotation that a page may ask for.
    match gambaran_kerangka::probe(path, false, false) {
        Ok(info) => Ok(ImageSize {
            width: info.width as usize,
            height: info.height as usize,
        }),
        Err(error) => Err(ReleaseError::ImageSize {
            path: path.to_path_buf(),
            // Its own text names the path again.
            error: match error {
                ImgSeqError::Image { message, .. } => message,
                error => error.to_string(),
            },
        }),
    }
}

#[derive(Clone, Copy)]
pub struct ImageSize {
    width: usize,
    height: usize,
}

struct Page {
    path: PathBuf,
    stem: String,
}

/// The images of `folder` in natural order.
fn list_pages(folder: &Path) -> Result<Vec<Page>, ReleaseError> {
    // `Source` would also open an archive, which cannot be renamed in.
    if !folder.is_dir() {
        return Err(ReleaseError::NotAFolder(folder.to_path_buf()));
    }
    let images = Source::open(folder)?.images();
    Ok(images
        .iter()
        .filter_map(|image| {
            Some(Page {
                path: image.path.clone()?,
                stem: image.stem.clone(),
            })
        })
        .collect())
}

/// Read every page name, or name all the files that cannot be read.
fn read_names<'a, T>(
    folder: &Path,
    pages: &'a [Page],
    parse: impl Fn(&'a str) -> Option<T>,
    expected: &'static str,
) -> Result<Vec<(&'a Path, T)>, ReleaseError> {
    if pages.is_empty() {
        return Err(ReleaseError::NoImages(folder.to_path_buf()));
    }
    let mut read = Vec::new();
    let mut files = Vec::new();
    for page in pages {
        match parse(&page.stem) {
            Some(name) => read.push((page.path.as_path(), name)),
            None => files.push(page.path.clone()),
        }
    }
    if !files.is_empty() {
        return Err(ReleaseError::UnknownNames { files, expected });
    }
    Ok(read)
}

const COMIC_NAME: &str = "Title - v01 - p000";

/// The check [`plan_volume_release`] starts with, for use before asking about chapters.
pub fn check_volume_folder(folder: &Path) -> Result<(), ReleaseError> {
    read_names(folder, &list_pages(folder)?, parse_comic_name, COMIC_NAME)?;
    Ok(())
}

/// The move that gives a file the release name `stem`, with the extension it has.
pub fn renamed(from: &Path, stem: &str) -> Move {
    let mut name = OsString::from(release_filename(stem));
    if let Some(extension) = from.extension() {
        name.push(".");
        name.push(extension);
    }
    (from.to_path_buf(), from.with_file_name(name))
}

/// What `releases` and `releasesch` are both told.
#[derive(Debug, Clone, Copy)]
pub struct Release<'a> {
    pub title: &'a str,
    pub publisher: &'a str,
    pub year: u32,
    pub publication: &'a MangaPublication,
    pub ripper_credit: &'a str,
    /// Around the credit in the archive title.
    pub bracket_type: BracketType,
    pub revision: Option<u32>,
    /// Only goes into the archive title.
    pub extra_metadata: Option<&'a str>,
    pub quality: Quality,
    pub quality_mapping: QualityMapping,
    /// How a chapter is written in the archive title, see [`format_volume_text`].
    pub chapter_c_prefix: bool,
    pub chapter_separator: &'a str,
}

impl Release<'_> {
    /// The title of the archive, which also goes into the tags. Not yet safe for a file name.
    pub fn archive_title(&self, volume: Option<Volume>, chapter: Option<Number>) -> String {
        let volume_text = format_volume_text(
            volume,
            chapter,
            self.chapter_c_prefix,
            self.chapter_separator,
        );
        format_archive_filename(&ArchiveName {
            title: self.title,
            year: self.year,
            publication: self.publication,
            ripper_credit: self.ripper_credit,
            bracket_type: self.bracket_type,
            volume_text: volume_text.as_deref(),
            extra_metadata: self.extra_metadata,
            revision: self.revision,
        })
    }

    /// The name of a page, still without what differs between `releases` and `releasesch`.
    fn image_name<'b>(&'b self, chapter: Number, page: &'b str) -> ImageName<'b> {
        ImageName {
            title: self.title,
            publisher: self.publisher,
            chapter,
            chapter_title: None,
            chapters: &[],
            page,
            publication: self.publication,
            ripper_credit: self.ripper_credit,
            volume: None,
            fallback_volume_name: "",
            extra_metadata: None,
            image_quality: None,
            revision: self.revision,
        }
    }

    /// What `releases` puts into the name of a page of a volume, but for the quality. `None` if no
    /// chapter has the page. `chapters` are in the order of their `numbers`.
    pub fn volume_page<'b>(
        &'b self,
        chapters: &'b [ChapterRange],
        numbers: &'b [Number],
        special_names: &'b HashMap<u32, String>,
        volume: Option<Volume>,
        page: PageName<'b>,
    ) -> Option<ImageName<'b>> {
        let chapter = find_chapter_for_page(chapters, page.first)?;
        Some(ImageName {
            chapter_title: chapter.name.as_deref(),
            chapters: numbers,
            volume: chapter.volume.or(volume),
            fallback_volume_name: "OShot",
            extra_metadata: special_names.get(&page.first).map(String::as_str),
            ..self.image_name(chapter.number, page.text)
        })
    }

    fn page_move(&self, path: &Path, name: ImageName<'_>) -> Result<Move, ReleaseError> {
        let image_quality = determine_quality_suffix(self.quality, path, &self.quality_mapping)?;
        let stem = format_daiz_like_filename(&ImageName {
            image_quality,
            ..name
        });
        Ok(renamed(path, &stem))
    }
}

/// What only `releases` is told.
#[derive(Debug, Clone, Copy)]
pub struct VolumeRelease<'a> {
    /// In any order. A page goes to the first chapter by number that covers it, so an open ended
    /// chapter takes everything from its first page on.
    pub chapters: &'a [ChapterRange],
    /// Page number to the text shown for it, such as `Cover`.
    pub special_names: &'a HashMap<u32, String>,
    /// Ignore the volumes in the file names.
    pub oneshot: bool,
    /// Title the archive with the lowest and highest volume found.
    pub omnibus: bool,
}

/// What only `releasesch` is told.
#[derive(Debug, Clone, Copy)]
pub struct ChapterRelease<'a> {
    pub chapter: Number,
    pub chapter_title: Option<&'a str>,
    pub volume: Option<Number>,
}

/// The renames of a release, and what the user should hear about them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleasePlan {
    pub moves: Vec<Move>,
    /// For tagging the pages. The text is not cleaned for use as a file name.
    pub archive_title: String,
    /// Pages outside every chapter range. They keep their name.
    pub skipped: Vec<PathBuf>,
    /// Some page has no volume, so it is named `OShot`.
    pub missing_volume: bool,
    /// An omnibus title was asked for, but fewer than two volumes were found.
    pub omnibus_ignored: bool,
}

/// Plan the names of a volume release from pages named like `Title - v01 - p000`.
pub fn plan_volume_release(
    folder: &Path,
    release: &Release<'_>,
    options: &VolumeRelease<'_>,
) -> Result<ReleasePlan, ReleaseError> {
    let pages = list_pages(folder)?;
    let pages = read_names(folder, &pages, parse_comic_name, COMIC_NAME)?;

    let mut chapters = options.chapters.to_vec();
    chapters.sort_by_key(|chapter| chapter.number);
    let numbers: Vec<Number> = chapters.iter().map(|chapter| chapter.number).collect();

    let mut moves = Vec::new();
    let mut skipped = Vec::new();
    let mut volumes = BTreeSet::new();
    let mut missing_volume = false;
    let mut archive_title = None;
    for (path, comic) in pages {
        let volume = comic.volume.filter(|_| !options.oneshot);
        missing_volume |= volume.is_none() && !options.oneshot;
        match volume {
            Some(Volume::Single(number)) => volumes.extend([number]),
            Some(Volume::Omnibus(first, last)) => volumes.extend([first, last]),
            None => {}
        }

        let special = options.special_names;
        let Some(name) = release.volume_page(&chapters, &numbers, special, volume, comic.page)
        else {
            skipped.push(path.to_path_buf());
            continue;
        };
        moves.push(release.page_move(path, name)?);
        // Without a volume it has none. A chapter number would only be the one of the first page.
        archive_title.get_or_insert_with(|| release.archive_title(volume, None));
    }
    let Some(mut archive_title) = archive_title else {
        return Err(ReleaseError::NothingInRanges);
    };

    let mut omnibus_ignored = false;
    if options.omnibus {
        match (volumes.first(), volumes.last()) {
            (Some(&first), Some(&last)) if first != last => {
                archive_title = release.archive_title(Some(Volume::Omnibus(first, last)), None);
            }
            _ => omnibus_ignored = true,
        }
    }

    Ok(ReleasePlan {
        moves,
        archive_title,
        skipped,
        missing_volume,
        omnibus_ignored,
    })
}

/// Plan the names of a single chapter from any pages that have a page number.
pub fn plan_chapter_release(
    folder: &Path,
    release: &Release<'_>,
    options: &ChapterRelease<'_>,
) -> Result<ReleasePlan, ReleaseError> {
    let pages = list_pages(folder)?;
    let pages = read_names(folder, &pages, parse_page_name, "p000")?;
    let volume = options.volume.map(Volume::Single);
    let moves = pages
        .into_iter()
        .map(|(path, page)| {
            let name = ImageName {
                chapter_title: options.chapter_title,
                volume,
                fallback_volume_name: "NA",
                ..release.image_name(options.chapter, page.text)
            };
            release.page_move(path, name)
        })
        .collect::<Result<_, _>>()?;
    Ok(ReleasePlan {
        moves,
        archive_title: release.archive_title(volume, Some(options.chapter)),
        skipped: Vec::new(),
        missing_volume: false,
        omnibus_ignored: false,
    })
}

/// How `shiftname` numbers the pages.
#[derive(Debug, Clone, Copy, Default)]
pub struct ShiftOptions<'a> {
    pub start_index: u32,
    pub title: Option<&'a str>,
    pub volume: Option<Volume>,
    /// Give a wide page as many numbers as the single pages it covers, as `p004-005`.
    pub spreads_aware: bool,
    /// Number the pages bottom up, so the last file becomes the first page.
    pub reverse: bool,
}

/// How many single pages each image covers, in numbering order.
///
/// A wide page is measured against the upright page closest to its height, scaled to that height,
/// and rounded to the nearest count. Between equally close ones, the nearest before it wins, then
/// the nearest after it. Without any upright page there is nothing to measure against, and every
/// image counts as one.
pub fn page_counts(sizes: &[ImageSize]) -> Vec<u64> {
    let upright = |size: &&ImageSize| size.width > 0 && size.width < size.height;
    sizes
        .iter()
        .enumerate()
        .map(|(at, size)| {
            if size.height == 0 || size.width <= size.height {
                return 1;
            }
            sizes[..at]
                .iter()
                .rev()
                .chain(&sizes[at + 1..])
                .filter(upright)
                .min_by_key(|single| single.height.abs_diff(size.height))
                .map_or(1, |single| {
                    let wide = size.width as u128 * single.height as u128;
                    let one = size.height as u128 * single.width as u128;
                    // The limit only matters for broken headers, and keeps the sums in range.
                    ((wide + one / 2) / one).clamp(1, u32::MAX.into()) as u64
                })
        })
        .collect()
}

/// Plan `Title - v01 - p000` names that count up in the natural order of the file names.
///
/// Numbers have at least three digits, and as many as the last one needs.
pub fn plan_shift(folder: &Path, options: &ShiftOptions<'_>) -> Result<Vec<Move>, ReleaseError> {
    let mut pages = list_pages(folder)?;
    if options.reverse {
        pages.reverse();
    }
    let counts = if options.spreads_aware {
        let sizes = pages
            .iter()
            .map(|page| image_size(&page.path))
            .collect::<Result<Vec<_>, _>>()?;
        page_counts(&sizes)
    } else {
        vec![1; pages.len()]
    };

    let volume = format_volume_text(options.volume, None, false, "x");
    let head: String = [options.title, volume.as_deref()]
        .into_iter()
        .flatten()
        .map(|part| format!("{part} - "))
        .collect();
    let stems = shift_stems(&head, options.start_index, &counts);
    let moves = pages.iter().zip(stems);
    Ok(moves
        .map(|(page, stem)| renamed(&page.path, &stem))
        .collect())
}

/// The names that `shiftname` gives, without an extension. `counts` has how many numbers each page
/// takes.
pub fn shift_stems(head: &str, start: u32, counts: &[u64]) -> Vec<String> {
    let mut next = u64::from(start);
    let last = next + counts.iter().sum::<u64>().saturating_sub(1);
    let width = last.to_string().len().max(3);
    counts
        .iter()
        .map(|&count| {
            let mut stem = format!("{head}p{next:0width$}");
            if count > 1 {
                stem += &format!("-{:0width$}", next + count - 1);
            }
            next += count;
            stem
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::TempDir;

    use super::*;
    use crate::naming::MANGA_PUBLICATION_TYPES;
    use crate::rename::{RenameError, apply_rename_order};

    /// A PNG up to its pixels, which is all that reading a size needs, followed by a marker to tell pages apart.
    fn png(width: u32, height: u32, marker: &str) -> Vec<u8> {
        let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        data.extend(width.to_be_bytes());
        data.extend(height.to_be_bytes());
        data.extend(b"\x08\x02\0\0\0\0\0\0\0\0\0\0\0IDAT");
        data.extend(marker.as_bytes());
        data
    }

    /// Each page is marked with its first name.
    fn folder(pages: &[(&str, u32, u32)]) -> TempDir {
        let dir = TempDir::new().unwrap();
        for &(name, width, height) in pages {
            fs::write(dir.path().join(name), png(width, height, name)).unwrap();
        }
        dir
    }

    fn singles(names: &[&str]) -> TempDir {
        let pages: Vec<_> = names.iter().map(|&name| (name, 1000, 1800)).collect();
        folder(&pages)
    }

    /// Every file as its name and the name it started with.
    fn snapshot(dir: &TempDir) -> Vec<(String, String)> {
        let mut files: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let data = fs::read(entry.path()).unwrap();
                let marker = String::from_utf8_lossy(&data[41.min(data.len())..]).into_owned();
                (entry.file_name().into_string().unwrap(), marker)
            })
            .collect();
        files.sort_by(|a, b| crate::archive::natural_cmp(&a.0, &b.0));
        files
    }

    fn pairs(files: &[(&str, &str)]) -> Vec<(String, String)> {
        files
            .iter()
            .map(|&(name, was)| (name.to_owned(), was.to_owned()))
            .collect()
    }

    fn apply(moves: &[Move]) {
        apply_rename_order(moves, false).unwrap();
    }

    fn release(title: &str) -> Release<'_> {
        Release {
            title,
            publisher: "Publisher",
            year: 2023,
            publication: &MANGA_PUBLICATION_TYPES[0],
            ripper_credit: "nao",
            bracket_type: BracketType::Square,
            revision: Some(1),
            extra_metadata: None,
            quality: Quality::Auto,
            quality_mapping: QualityMapping::default(),
            chapter_c_prefix: false,
            chapter_separator: "x",
        }
    }

    fn chapter(number: &str, name: Option<&str>, pages: &str) -> ChapterRange {
        let (pages, is_single) = crate::number::parse_ch_ranges(pages).unwrap();
        ChapterRange {
            number: number.parse().unwrap(),
            name: name.map(str::to_owned),
            pages,
            is_single,
            volume: None,
        }
    }

    fn volume_release<'a>(
        chapters: &'a [ChapterRange],
        special_names: &'a HashMap<u32, String>,
    ) -> VolumeRelease<'a> {
        VolumeRelease {
            chapters,
            special_names,
            oneshot: false,
            omnibus: false,
        }
    }

    #[test]
    fn volume_release_is_renamed() {
        let dir = folder(&[
            ("Raw - v01 - p000.png", 1400, 2000),
            ("Raw - v01 - p001.PNG", 1000, 1500),
            ("Raw - v01 - p002-003.png", 2500, 1800),
            ("Raw - v01 - p004.png", 1000, 1800),
            ("Raw - v02 - p005.png", 1000, 1800),
            ("Raw - v02 - p009.png", 1000, 1800),
        ]);
        // Out of order, as they may be typed.
        let chapters = [
            chapter("1.2", Some("B/2"), "4-5"),
            chapter("1.1", None, "1-3"),
            chapter("1", Some("Start"), "0-0"),
        ];
        let special = HashMap::from([(0, "Cover".to_owned()), (2, "Colour".to_owned())]);
        let mut options = volume_release(&chapters, &special);
        let mut release = release("A/B");
        release.extra_metadata = Some("extra");
        release.revision = Some(2);

        let plan = plan_volume_release(dir.path(), &release, &options).unwrap();
        assert_eq!(
            plan.archive_title,
            "A/B v01 (2023) (extra) (Digital) [nao] (v2)"
        );
        assert_eq!(plan.skipped, [dir.path().join("Raw - v02 - p009.png")]);
        assert!(!plan.missing_volume && !plan.omnibus_ignored);
        apply(&plan.moves);
        assert_eq!(
            snapshot(&dir),
            pairs(&[
                (
                    "A／B - c001 (v01) - p000 [Cover] [dig] [Start] [Publisher] [nao] {HQ} {r2}.png",
                    "Raw - v01 - p000.png"
                ),
                (
                    "A／B - c001x1 (c001.1) (v01) - p001 [dig] [Publisher] [nao] {LQ} {r2}.PNG",
                    "Raw - v01 - p001.PNG"
                ),
                (
                    "A／B - c001x1 (c001.1) (v01) - p002-003 [Colour] [dig] [Publisher] [nao] {r2}.png",
                    "Raw - v01 - p002-003.png"
                ),
                (
                    "A／B - c001x2 (c001.2) (v01) - p004 [dig] [B／2] [Publisher] [nao] {r2}.png",
                    "Raw - v01 - p004.png"
                ),
                (
                    "A／B - c001x2 (c001.2) (v02) - p005 [dig] [B／2] [Publisher] [nao] {r2}.png",
                    "Raw - v02 - p005.png"
                ),
                ("Raw - v02 - p009.png", "Raw - v02 - p009.png"),
            ])
        );

        // The names still read as pages, so the title can be asked for again.
        options.omnibus = true;
        let again = plan_volume_release(dir.path(), &release, &options).unwrap();
        assert!(again.missing_volume && again.omnibus_ignored);
    }

    #[test]
    fn a_chapter_can_name_its_own_volume_of_an_omnibus() {
        let dir = singles(&["T - v01-02 - p001.png", "T - v01-02 - p002.png"]);
        let chapters = [
            ChapterRange {
                volume: Some("2".parse().unwrap()),
                ..chapter("2", None, "2-2")
            },
            chapter("1", None, "1-1"),
        ];
        let special = HashMap::new();
        let options = volume_release(&chapters, &special);
        let plan = plan_volume_release(dir.path(), &release("T"), &options).unwrap();
        assert_eq!(plan.archive_title, "T v01-02 (2023) (Digital) [nao]");
        let names: Vec<String> = plan
            .moves
            .iter()
            .map(|(_, to)| to.to_string_lossy().into_owned())
            .collect();
        assert!(names[0].contains("c001 (v01)"), "{names:?}");
        assert!(names[1].contains("c002 (v02)"), "{names:?}");
    }

    #[test]
    fn names_from_shiftname_with_an_omnibus_are_read() {
        let dir = singles(&["T - v01-02 - p001.png"]);
        let chapters = [chapter("1", None, "1")];
        let special = HashMap::new();
        let options = volume_release(&chapters, &special);
        let plan = plan_volume_release(dir.path(), &release("T"), &options).unwrap();
        assert_eq!(plan.archive_title, "T v01-02 (2023) (Digital) [nao]");
        assert!(!plan.missing_volume);
        let name = plan.moves[0].1.to_string_lossy();
        assert!(name.contains("T - c001 (v01) - p001 "), "{name}");
    }

    #[test]
    fn omnibus_and_oneshot_titles() {
        let dir = singles(&["T - v03 - p001.png", "T - v01.5 - p002.png", "T - p003.png"]);
        let chapters = [chapter("7.5", None, "1")];
        let special = HashMap::new();
        let mut options = volume_release(&chapters, &special);
        options.omnibus = true;
        let plan = plan_volume_release(dir.path(), &release("T"), &options).unwrap();
        assert_eq!(plan.archive_title, "T v01.5-03 (2023) (Digital) [nao]");
        assert!(plan.missing_volume && !plan.omnibus_ignored);

        options.oneshot = true;
        let plan = plan_volume_release(dir.path(), &release("T"), &options).unwrap();
        // The volume is left out, not replaced by the chapter of the first page.
        assert_eq!(plan.archive_title, "T (2023) (Digital) [nao]");
        assert!(!plan.missing_volume && plan.omnibus_ignored);
        assert!(
            plan.moves
                .iter()
                .all(|(_, to)| { to.to_string_lossy().contains("c007x1 (OShot)") })
        );
    }

    #[test]
    fn open_ended_chapter_takes_the_rest() {
        let dir = singles(&["T - v01 - p001.png", "T - v01 - p002.png"]);
        let chapters = [chapter("2", None, "2"), chapter("1", None, "1")];
        let special = HashMap::new();
        let plan = plan_volume_release(
            dir.path(),
            &release("T"),
            &volume_release(&chapters, &special),
        )
        .unwrap();
        assert!(
            plan.moves
                .iter()
                .all(|(_, to)| to.to_string_lossy().contains("c001 "))
        );
    }

    #[test]
    fn volume_release_refuses() {
        let chapters = [chapter("1", None, "5")];
        let special = HashMap::new();
        let options = volume_release(&chapters, &special);
        let plan = |dir: &TempDir| {
            plan_volume_release(dir.path(), &release("T"), &options)
                .unwrap_err()
                .to_string()
        };

        let dir = singles(&["T - v01 - p005.png", "cover.png", "T p006.png"]);
        let error = plan(&dir);
        assert!(error.contains("2 file(s)") && error.contains("cover.png"));
        assert!(error.contains("T p006.png") && !error.contains("p005"));
        assert!(check_volume_folder(dir.path()).is_err());

        assert!(plan(&singles(&["T - v01 - p001.png"])).contains("chapter ranges"));
        assert!(plan(&singles(&["notes.txt"])).starts_with("no images"));
        assert!(matches!(
            check_volume_folder(&dir.path().join("cover.png")),
            Err(ReleaseError::NotAFolder(_))
        ));
    }

    #[test]
    fn two_pages_with_one_name_are_named() {
        let dir = singles(&["A - v01 - p001.png", "B - v01 - p001.png"]);
        let before = snapshot(&dir);
        let chapters = [chapter("1", None, "1")];
        let special = HashMap::new();
        let plan = plan_volume_release(
            dir.path(),
            &release("T"),
            &volume_release(&chapters, &special),
        )
        .unwrap();
        let error = apply_rename_order(&plan.moves, false).unwrap_err();
        assert!(matches!(error, RenameError::DuplicateDestinations(_)));
        let error = error.to_string();
        assert!(
            error.contains("A - v01 - p001.png, B - v01 - p001.png"),
            "{error}"
        );
        assert_eq!(snapshot(&dir), before);
    }

    #[test]
    fn chapter_release_is_renamed() {
        let dir = folder(&[("p1.png", 1000, 2000), ("scan p002-003.png", 2000, 1400)]);
        let mut options = ChapterRelease {
            chapter: "3.5".parse().unwrap(),
            chapter_title: Some("Why/Not"),
            volume: None,
        };
        let mut release = release("A/B");
        release.extra_metadata = Some("JPN");
        let plan = plan_chapter_release(dir.path(), &release, &options).unwrap();
        assert_eq!(plan.archive_title, "A/B 003x1 (2023) (JPN) (Digital) [nao]");
        apply(&plan.moves);
        assert_eq!(
            snapshot(&dir),
            pairs(&[
                (
                    "A／B - c003x1 (NA) - p1 [dig] [Why／Not] [Publisher] [nao] {HQ}.png",
                    "p1.png"
                ),
                (
                    "A／B - c003x1 (NA) - p002-003 [dig] [Why／Not] [Publisher] [nao] {LQ}.png",
                    "scan p002-003.png"
                ),
            ])
        );

        options.volume = Some("2".parse().unwrap());
        release.quality = Quality::High;
        let plan = plan_chapter_release(dir.path(), &release, &options).unwrap();
        assert_eq!(plan.archive_title, "A/B v02 (2023) (JPN) (Digital) [nao]");
        assert!(plan.moves[0].1.to_string_lossy().contains("(v02)"));

        assert!(matches!(
            plan_chapter_release(singles(&["cover.png"]).path(), &release, &options),
            Err(ReleaseError::UnknownNames { .. })
        ));
    }

    #[test]
    fn quality_suffixes() {
        let mapping = QualityMapping::default();
        let suffix = |quality, height| {
            let dir = folder(&[("a.png", 10, height)]);
            determine_quality_suffix(quality, &dir.path().join("a.png"), &mapping).unwrap()
        };
        assert_eq!(suffix(Quality::Auto, 1500), Some("LQ"));
        assert_eq!(suffix(Quality::Auto, 1501), None);
        assert_eq!(suffix(Quality::Auto, 1999), None);
        assert_eq!(suffix(Quality::Auto, 2000), Some("HQ"));
        assert_eq!(suffix(Quality::Low, 4000), Some("LQ"));
        assert_eq!(suffix(Quality::High, 10), Some("HQ"));

        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("bad.png"), "not an image").unwrap();
        let error = plan_shift(
            dir.path(),
            &ShiftOptions {
                spreads_aware: true,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("bad.png"), "{error}");
    }

    fn shifted(dir: &TempDir, options: ShiftOptions<'_>) -> Vec<String> {
        apply(&plan_shift(dir.path(), &options).unwrap());
        snapshot(dir).into_iter().map(|(name, _)| name).collect()
    }

    #[test]
    fn shift_uses_natural_order() {
        let dir = singles(&["10.jpg", "2.jpg", "1.JPG"]);
        let title = Some("A/B");
        let volume = Some("1-2".parse().unwrap());
        apply(
            &plan_shift(
                dir.path(),
                &ShiftOptions {
                    title,
                    volume,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        assert_eq!(
            snapshot(&dir),
            pairs(&[
                ("A／B - v01-02 - p000.JPG", "1.JPG"),
                ("A／B - v01-02 - p001.jpg", "2.jpg"),
                ("A／B - v01-02 - p002.jpg", "10.jpg"),
            ])
        );
        assert_eq!(
            plan_shift(singles(&[]).path(), &Default::default()).unwrap(),
            []
        );
    }

    #[test]
    fn shift_width_fits_the_last_number() {
        let from = |start_index| ShiftOptions {
            start_index,
            ..Default::default()
        };
        let two = ["a.png", "b.png"];
        assert_eq!(shifted(&singles(&two), from(998)), ["p998.png", "p999.png"]);
        assert_eq!(
            shifted(&singles(&two), from(999)),
            ["p0999.png", "p1000.png"]
        );
        // The spread is what takes the numbers to four digits.
        let dir = folder(&[("a.png", 1000, 1800), ("b.png", 2000, 1800)]);
        let options = ShiftOptions {
            spreads_aware: true,
            ..from(998)
        };
        assert_eq!(shifted(&dir, options), ["p0998.png", "p0999-1000.png"]);
    }

    #[test]
    fn shift_spreads() {
        let options = ShiftOptions {
            spreads_aware: true,
            ..Default::default()
        };
        // A spread before the first single page of its height.
        let dir = folder(&[
            ("1.png", 1999, 1800),
            ("2.png", 1000, 1800),
            ("3.png", 3000, 1800),
            ("4.png", 1800, 1800),
        ]);
        assert_eq!(
            shifted(&dir, options),
            ["p000-001.png", "p002.png", "p003-005.png", "p006.png"]
        );
        let dir = folder(&[("1.png", 2000, 1400), ("2.png", 2000, 1400)]);
        assert_eq!(shifted(&dir, options), ["p000.png", "p001.png"]);
    }

    #[test]
    fn spread_counts() {
        let counts = |sizes: &[(usize, usize)]| {
            let sizes: Vec<_> = sizes
                .iter()
                .map(|&(width, height)| ImageSize { width, height })
                .collect();
            page_counts(&sizes)
        };
        // Truncating would call this one page.
        assert_eq!(counts(&[(1000, 1800), (1999, 1800)]), [1, 2]);
        // Heights that differ by a little, or a lot.
        assert_eq!(counts(&[(1000, 1800), (1998, 1797)]), [1, 2]);
        assert_eq!(counts(&[(1000, 1800), (1000, 900)]), [1, 2]);
        // The closest height wins, then the page before.
        let sizes = [(700, 1800), (500, 900), (2000, 1800)];
        assert_eq!(counts(&sizes), [1, 1, 3]);
        let sizes = [(1000, 1800), (2000, 1800), (500, 1800)];
        assert_eq!(counts(&sizes), [1, 2, 1]);
        let sizes = [(2000, 1800), (1000, 1800), (500, 1800)];
        assert_eq!(counts(&sizes), [2, 1, 1]);
        // Barely wider than high, and sizes that make no sense.
        assert_eq!(counts(&[(1700, 1800), (1801, 1800)]), [1, 1]);
        assert_eq!(counts(&[(0, 10), (20, 10), (10, 0)]), [1, 1, 1]);
    }

    fn numbered() -> TempDir {
        singles(&[
            "Series - v01 - p001.jpg",
            "Series - v01 - p002.jpg",
            "Series - v01 - p003.jpg",
            "Series - v01 - p004.jpg",
            "Series - v01 - p005.jpg",
        ])
    }

    fn series(start_index: u32, reverse: bool) -> ShiftOptions<'static> {
        ShiftOptions {
            start_index,
            title: Some("Series"),
            volume: Some(Volume::Single("1".parse().unwrap())),
            reverse,
            ..Default::default()
        }
    }

    /// `test_shiftname_style_shift_is_safe`.
    #[test]
    fn shiftname_style_shift_is_safe() {
        let dir = numbered();
        let before = snapshot(&dir);
        apply(&plan_shift(dir.path(), &series(1, false)).unwrap());
        assert_eq!(snapshot(&dir), before);

        apply(&plan_shift(dir.path(), &series(2, false)).unwrap());
        let after = snapshot(&dir);
        assert_eq!(after[0].0, "Series - v01 - p002.jpg");
        assert!(
            after
                .iter()
                .map(|file| &file.1)
                .eq(before.iter().map(|file| &file.1))
        );
    }

    /// `test_reverse_on_numbered_pages_is_not_silently_clobbered`.
    #[test]
    fn reverse_on_numbered_pages_is_refused() {
        let dir = numbered();
        let before = snapshot(&dir);
        let moves = plan_shift(dir.path(), &series(0, true)).unwrap();

        let page = |number| dir.path().join(format!("Series - v01 - p{number:03}.jpg"));
        assert!(moves.contains(&(page(5), page(0))));
        assert!(moves.contains(&(page(1), page(4))));

        // Every name moves, so `p000` is free and only part of this is a cycle.
        let error = apply_rename_order(&moves, false).unwrap_err();
        assert!(matches!(error, RenameError::Cycle(_)), "{error}");
        assert_eq!(snapshot(&dir), before);
    }
}
