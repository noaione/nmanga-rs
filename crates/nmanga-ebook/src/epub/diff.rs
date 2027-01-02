//! What differs between two EPUBs, from `epub_diff.py`.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::thread::{self, ScopedJoinHandle};

use cetak_buku_epub::Book;
use cetak_buku_epub::package::{CONTAINER, Package, read_package, rootfile};
use cetak_buku_epub::page::{Shown, read_page};
use cetak_buku_epub::path::resolve;
use cetak_buku_epub::text::decode;
use cetak_buku_epub::xml::{Node, get, scan};
use nmanga_core::cancel::CancelToken;
use nmanga_image::codec;
use nmanga_image::threads::{limit, share_of};
use similar::TextDiff;

use super::EpubError;
use super::merge::{broken, canonical, files, read_text, unreadable};

/// An EPUB file or an unpacked EPUB folder.
enum EpubBook {
    Zip(Book),
    Folder {
        root: PathBuf,
        files: BTreeSet<String>,
        package_path: String,
        package: Package,
    },
}

impl EpubBook {
    fn open(path: &Path) -> Result<Self, EpubError> {
        if !path.is_dir() {
            return Ok(Self::Zip(Book::open(path)?));
        }
        let root = canonical(path)?;
        let names = files(&root, false)?;
        let file_set: BTreeSet<String> = names.into_iter().collect();
        let exists = |name: &str| file_set.contains(name);
        let container = read_text(&root, CONTAINER)?;
        let package_path =
            rootfile(&container.text).map_err(|reason| broken(&root, CONTAINER, reason))?;
        let package = read_text(&root, &package_path)?;
        let package = read_package(&package.text, &package_path, exists)
            .map_err(|reason| broken(&root, &package_path, reason))?;
        Ok(Self::Folder {
            root,
            files: file_set,
            package_path,
            package,
        })
    }

    fn package(&self) -> &Package {
        match self {
            Self::Zip(book) => &book.package,
            Self::Folder { package, .. } => package,
        }
    }

    fn package_mut(&mut self) -> &mut Package {
        match self {
            Self::Zip(book) => &mut book.package,
            Self::Folder { package, .. } => package,
        }
    }

    fn package_path(&self) -> &str {
        match self {
            Self::Zip(book) => &book.package_path,
            Self::Folder { package_path, .. } => package_path,
        }
    }

    fn names(&self) -> HashSet<String> {
        match self {
            Self::Zip(book) => book.names(),
            Self::Folder { files, .. } => files.iter().cloned().collect(),
        }
    }

    fn has(&self, name: &str) -> bool {
        match self {
            Self::Zip(book) => book.has(name),
            Self::Folder { files, .. } => files.contains(name),
        }
    }

    fn stamp(&mut self, name: &str) -> Option<(u64, u32)> {
        match self {
            Self::Zip(book) => book.stamp(name),
            Self::Folder { root, files, .. } => {
                if !files.contains(name) {
                    return None;
                }
                let data = fs::read(root.join(name)).ok()?;
                Some((data.len() as u64, crc32(&data)))
            }
        }
    }

    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, EpubError> {
        match self {
            Self::Zip(book) => Ok(book.read(name)?),
            Self::Folder { root, files, .. } => {
                if !files.contains(name) {
                    return Ok(None);
                }
                let path = root.join(name);
                match fs::read(&path) {
                    Ok(data) => Ok(Some(data)),
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(unreadable(&path, error)),
                }
            }
        }
    }
}

/// Standard IEEE CRC-32, matching ZIP entry CRCs so unpacked folders pair identically with EPUBs.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Files that are compared as text, and ones that never are. Others are text if they read as it.
const TEXT: [&str; 11] = [
    "css", "htm", "html", "js", "json", "ncx", "opf", "svg", "txt", "xhtml", "xml",
];
const BINARY: [&str; 30] = [
    "7z", "aac", "avi", "avif", "bin", "bmp", "eot", "flac", "gif", "gz", "jpeg", "jpg", "jxl",
    "m4a", "mkv", "mp3", "mp4", "ogg", "otf", "png", "rar", "tif", "tiff", "ttf", "wav", "webm",
    "webp", "woff", "woff2", "zip",
];
const IMAGES: [&str; 10] = [
    "avif", "bmp", "gif", "jpeg", "jpg", "jxl", "png", "tif", "tiff", "webp",
];

/// How many images are compared at once. Each pair can need 100 MB.
const AT_ONCE: usize = 6;

/// For text files whose bytes differ, and not their lines.
const SAME_LINES: &str = "only line endings, BOM or encoding differ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Identical,
    /// The same page further on or back, with its numbers changed to match.
    Moved,
    Modified,
    ImageModified,
    /// Other bytes, and the same pixels.
    Reencoded,
    Added,
    Removed,
    /// Both name it, and neither has it.
    Missing,
}

impl Status {
    pub fn is_change(self) -> bool {
        !matches!(self, Self::Identical | Self::Moved | Self::Missing)
    }
}

/// A page, or two that belong together.
#[derive(Debug)]
pub struct PageDiff {
    /// From 0, in the new book, or in the old one for a removed page.
    pub position: usize,
    pub status: Status,
    pub name: String,
    pub image: Option<String>,
    pub detail: String,
    /// The lines of a unified diff of the page.
    pub diff: Vec<String>,
}

/// A file that is neither a page nor the image of one.
#[derive(Debug)]
pub struct FileDiff {
    pub name: String,
    pub status: Status,
    pub old_size: Option<usize>,
    pub new_size: Option<usize>,
    pub detail: String,
    pub diff: Vec<String>,
}

#[derive(Debug)]
pub struct BookDiff {
    pub pages: Vec<PageDiff>,
    pub files: Vec<FileDiff>,
}

impl BookDiff {
    /// How many pages and files differ.
    pub fn changes(&self) -> usize {
        let pages = self.pages.iter().filter(|page| page.status.is_change());
        let files = self.files.iter().filter(|file| file.status.is_change());
        pages.count() + files.count()
    }
}

/// A page of one book, as much as it takes to find its partner.
struct Page {
    name: String,
    image: Option<String>,
    page_stamp: Option<(u64, u32)>,
    image_stamp: Option<(u64, u32)>,
}

fn pages(book: &mut EpubBook) -> Result<Vec<Page>, EpubError> {
    let spine = std::mem::take(&mut book.package_mut().spine);
    let mut pages = Vec::new();
    for entry in spine {
        let name = entry.unwrap_or_else(|name| name);
        // A page that cannot be parsed is still compared by its bytes.
        let image = book.read(&name)?.and_then(|data| {
            let shown = read_page(&data).ok()?.shown;
            shown.into_iter().find_map(|shown| match shown {
                Shown::Image(link) => resolve(&name, &link, |name| book.has(name)),
                Shown::Placeholder => None,
            })
        });
        pages.push(Page {
            page_stamp: book.stamp(&name),
            image_stamp: image.as_deref().and_then(|image| book.stamp(image)),
            name,
            image,
        });
    }
    Ok(pages)
}

/// The pages that belong together, in the order of both books. What has no partner is alone.
///
/// Pages with the same content or the same image are lined up first, as many of both as there can
/// be. Between two of them, the rest is paired in order.
fn line_up(old: &[Page], new: &[Page]) -> Vec<(Option<usize>, Option<usize>)> {
    // The image counts for more: without its number, the XHTML of a comic is often the same on
    // every page, so it would match the pages at the same place instead of the moved ones.
    let score = |i: usize, j: usize| {
        let same = |a: Option<(u64, u32)>, b| u32::from(a.is_some() && a == b);
        same(old[i].page_stamp, new[j].page_stamp)
            + 3 * same(old[i].image_stamp, new[j].image_stamp)
    };
    let (n, m) = (old.len(), new.len());
    let mut best = vec![vec![0; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let matched = match score(i, j) {
                0 => 0,
                score => best[i + 1][j + 1] + score,
            };
            best[i][j] = matched.max(best[i + 1][j]).max(best[i][j + 1]);
        }
    }

    let mut pairs = Vec::new();
    let pair_up = |pairs: &mut Vec<_>, mut old: Range<usize>, mut new: Range<usize>| loop {
        match (old.next(), new.next()) {
            (None, None) => break,
            pair => pairs.push(pair),
        }
    };
    let (mut i, mut j, mut from) = (0, 0, (0, 0));
    while i < n && j < m {
        let score = score(i, j);
        if score > 0 && best[i][j] == best[i + 1][j + 1] + score {
            pair_up(&mut pairs, from.0..i, from.1..j);
            pairs.push((Some(i), Some(j)));
            (i, j) = (i + 1, j + 1);
            from = (i, j);
        } else if best[i][j] == best[i + 1][j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pair_up(&mut pairs, from.0..n, from.1..m);
    pairs
}

/// Compares two EPUBs. Volatile metadata of the package documents is left out unless `strict`.
///
/// `progress` gets the number of pages and files done and the total.
pub fn diff(
    old_path: &Path,
    new_path: &Path,
    strict: bool,
    context: usize,
    cancel: &CancelToken,
    mut progress: impl FnMut(usize, usize),
) -> Result<BookDiff, EpubError> {
    let mut old = EpubBook::open(old_path)?;
    let mut new = EpubBook::open(new_path)?;
    let old_pages = pages(&mut old)?;
    let new_pages = pages(&mut new)?;
    let pairs = line_up(&old_pages, &new_pages);

    // Pages and their images are not listed again as files.
    let used: BTreeSet<&str> = old_pages
        .iter()
        .chain(&new_pages)
        .flat_map(|page| [Some(page.name.as_str()), page.image.as_deref()])
        .flatten()
        .collect();
    let mut names: BTreeSet<String> = old.names().into_iter().chain(new.names()).collect();
    for book in [&old, &new] {
        names.extend(book.package().manifest.iter().map(|item| item.path.clone()));
    }
    names.retain(|name| !used.contains(name.as_str()));

    let total = pairs.len() + names.len();
    let mut done = 0;
    let mut step = || {
        done += 1;
        progress(done, total);
        cancel.check()
    };

    let mut pages = Vec::new();
    for pairs in pairs.chunks(share_of(1).min(AT_ONCE)) {
        let mut found = Vec::new();
        for pair in pairs {
            found.push(match *pair {
                (Some(i), Some(j)) => diff_page(
                    (&mut old, &old_pages[i]),
                    (&mut new, &new_pages[j]),
                    (i, j),
                    context,
                )?,
                (Some(i), None) => (alone(&old, &old_pages[i], i, Status::Removed), None),
                (None, Some(j)) => (alone(&new, &new_pages[j], j, Status::Added), None),
                (None, None) => continue,
            });
        }
        for page in compare_images(found) {
            pages.push(page);
            step()?;
        }
    }

    let mut files = Vec::new();
    for name in names {
        files.push(diff_file(&mut old, &mut new, name, strict, context)?);
        step()?;
    }
    Ok(BookDiff { pages, files })
}

fn alone(book: &EpubBook, page: &Page, position: usize, status: Status) -> PageDiff {
    let detail = match &page.image {
        _ if !book.has(&page.name) => "page is missing",
        Some(image) if !book.has(image) => "image is missing",
        _ => "",
    };
    PageDiff {
        position,
        status,
        name: page.name.clone(),
        image: page.image.clone(),
        detail: detail.into(),
        diff: Vec::new(),
    }
}

/// Says which of the two books does not have something.
fn missing(what: &str, old: bool, new: bool) -> Option<String> {
    let books = match (old, new) {
        (true, true) => "both books",
        (true, false) => "the old book",
        (false, true) => "the new book",
        (false, false) => return None,
    };
    Some(format!("{what} is missing in {books}"))
}

/// Two images that are not the same file.
type Images = (Vec<u8>, Vec<u8>);

/// Adds how the images of the pages differ, each pair on its own thread.
fn compare_images(pages: Vec<(PageDiff, Option<Images>)>) -> Vec<PageDiff> {
    thread::scope(|scope| {
        let compare = |(old, new)| {
            scope.spawn(move || {
                limit(1);
                compare(old, new)
            })
        };
        let pages: Vec<_> = pages
            .into_iter()
            .map(|(page, images)| (page, images.map(compare)))
            .collect();
        let finish = |(mut page, compared): (PageDiff, Option<ScopedJoinHandle<_>>)| {
            if let Some(compared) = compared {
                let (difference, same_pixels): (String, _) =
                    compared.join().unwrap_or_else(|panic| resume_unwind(panic));
                if same_pixels && page.status == Status::ImageModified {
                    page.status = Status::Reencoded;
                }
                if !page.detail.is_empty() {
                    page.detail += "; ";
                }
                page.detail += &difference;
            }
            page
        };
        pages.into_iter().map(finish).collect()
    })
}

/// Everything but how the images differ, which [`compare_images`] adds.
fn diff_page(
    (old, old_page): (&mut EpubBook, &Page),
    (new, new_page): (&mut EpubBook, &Page),
    (old_position, position): (usize, usize),
    context: usize,
) -> Result<(PageDiff, Option<Images>), EpubError> {
    let before = old.read(&old_page.name)?;
    let after = new.read(&new_page.name)?;
    let read = |book: &mut EpubBook, page: &Page| match &page.image {
        Some(image) => book.read(image),
        None => Ok(None),
    };
    let old_image = read(old, old_page)?;
    let new_image = read(new, new_page)?;

    let gone = missing("page", before.is_none(), after.is_none());
    let image_gone = missing(
        "image",
        old_page.image.is_some() && old_image.is_none(),
        new_page.image.is_some() && new_image.is_none(),
    );
    let same_page = before == after;
    let same_image = old_image == new_image;
    let moved = position as i128 - old_position as i128;
    let only_moved = same_image
        && old_image.is_some()
        && matches!((&before, &after), (Some(a), Some(b)) if numbers_moved(a, b, moved));
    let mut diff = Vec::new();
    if let (Some(before), Some(after)) = (&before, &after)
        && !same_page
        && !only_moved
    {
        diff = text_diff(&old_page.name, &new_page.name, before, after, context);
    }

    let status = if before.is_none() && after.is_none() {
        Status::Missing
    } else if !same_page && only_moved {
        Status::Moved
    } else if !same_page {
        Status::Modified
    } else if !same_image {
        Status::ImageModified
    } else if image_gone.is_some() {
        Status::Missing
    } else {
        Status::Identical
    };
    let mut detail: Vec<String> = gone.into_iter().collect();
    if status == Status::Modified && before.is_some() && after.is_some() && diff.is_empty() {
        detail.push(SAME_LINES.into());
    }
    let mut images = None;
    if let Some(image_gone) = image_gone {
        detail.push(image_gone);
    } else if !same_image {
        match (old_image, new_image) {
            (Some(old), Some(new)) => images = Some((old, new)),
            (None, _) => detail.push("image added".into()),
            (_, None) => detail.push("image removed".into()),
        }
    }

    let page = PageDiff {
        position,
        status,
        name: new_page.name.clone(),
        image: new_page.image.clone().or_else(|| old_page.image.clone()),
        detail: detail.join("; "),
        diff,
    };
    Ok((page, images))
}

/// Whether two pages differ only in numbers, such as `Page #7` and `p007.png`, and each of those
/// by as much as the page has moved.
fn numbers_moved(old: &[u8], new: &[u8], by: i128) -> bool {
    let (Some(old), Some(new)) = (decode(old), decode(new)) else {
        return false;
    };
    let parts = |text: &str| -> Vec<String> {
        let same_kind = |a: &u8, b: &u8| a.is_ascii_digit() == b.is_ascii_digit();
        text.as_bytes()
            .chunk_by(same_kind)
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect()
    };
    let (old, new) = (parts(&old.text), parts(&new.text));
    let number = |part: &str| part.parse::<u64>().ok().map(i128::from);
    by != 0
        && old.len() == new.len()
        && old.iter().zip(&new).all(|(a, b)| {
            a == b || matches!((number(a), number(b)), (Some(a), Some(b)) if b - a == by)
        })
}

/// How two images differ, and whether they look the same.
fn compare(old: Vec<u8>, new: Vec<u8>) -> (String, bool) {
    let sizes = (old.len(), new.len());
    match codec::compare_pixels(old, new) {
        Ok(found) if found.percent == 0.0 && !found.resized => ("same pixels".into(), true),
        Ok(found) => {
            let resized = if found.resized { " (resized)" } else { "" };
            let detail = format!(
                "{:.2}% of the pixels differ{resized}, mean Δ {:.2}",
                found.percent, found.mean
            );
            (detail, false)
        }
        Err(_) => (
            format!("image differs ({} -> {} bytes)", sizes.0, sizes.1),
            false,
        ),
    }
}

fn diff_file(
    old: &mut EpubBook,
    new: &mut EpubBook,
    name: String,
    strict: bool,
    context: usize,
) -> Result<FileDiff, EpubError> {
    let before = old.read(&name)?;
    let after = new.read(&name)?;
    let (old_size, new_size) = (before.as_ref().map(Vec::len), after.as_ref().map(Vec::len));
    let mut detail = String::new();
    let mut diff = Vec::new();
    let status = match (before, after) {
        (None, None) => {
            detail = missing("file", true, true).unwrap_or_default();
            Status::Missing
        }
        (None, _) => Status::Added,
        (_, None) => Status::Removed,
        (Some(mut before), Some(mut after)) => {
            if !strict {
                for (book, data) in [(&*old, &mut before), (&*new, &mut after)] {
                    if name == book.package_path() {
                        normalize(data);
                    }
                }
            }
            let extension = name.rsplit(['.', '/']).next().unwrap_or_default();
            let extension = extension.to_ascii_lowercase();
            let extension = extension.as_str();
            let text = !BINARY.contains(&extension)
                && [&before, &after].iter().all(|data| {
                    decode(data)
                        .is_some_and(|text| TEXT.contains(&extension) || !text.text.contains('\0'))
                });
            if before == after {
                Status::Identical
            } else if text {
                diff = text_diff(&name, &name, &before, &after, context);
                if diff.is_empty() {
                    detail = SAME_LINES.into();
                }
                Status::Modified
            } else if IMAGES.contains(&extension) {
                let (difference, same_pixels) = compare(before, after);
                detail = difference;
                if same_pixels {
                    Status::Reencoded
                } else {
                    Status::Modified
                }
            } else {
                detail = "binary content differs".into();
                Status::Modified
            }
        }
    };
    Ok(FileDiff {
        name,
        status,
        old_size,
        new_size,
        detail,
        diff,
    })
}

/// Takes what changes with every build out of a package document: `dc:identifier`, `dc:date` and
/// `dcterms:modified`. The rest of the file stays as it is written.
fn normalize(data: &mut Vec<u8>) {
    let Some(file) = decode(data) else {
        return;
    };
    let text = &file.text;
    let mut cuts: Vec<Range<usize>> = Vec::new();
    // Where the element that is being cut starts, and how deep it is.
    let mut open = None;
    let scanned = scan(text, |around, node| match node {
        Node::Element {
            name,
            attributes,
            tag,
            empty,
        } if around.last() == Some(&"metadata") => {
            let volatile = matches!(name, "identifier" | "date")
                || name == "meta"
                    && get(attributes, "property").as_deref() == Some("dcterms:modified");
            if volatile && empty {
                cuts.push(tag);
            } else if volatile {
                open = Some((tag.start, around.len()));
            }
        }
        Node::End { tag, .. } => {
            if let Some((start, depth)) = open
                && around.len() == depth
            {
                cuts.push(start..tag.end);
                open = None;
            }
        }
        _ => {}
    });
    if scanned.is_err() {
        return;
    }

    let mut kept = String::new();
    let mut from = 0;
    for cut in cuts {
        let (mut start, mut end) = (cut.start, cut.end);
        // An element that has its line to itself takes the line with it.
        let before = text[..start].trim_end_matches([' ', '\t']);
        let after = text[end..].trim_start_matches([' ', '\t', '\r']);
        if before.ends_with('\n') && after.starts_with('\n') {
            start = before.len();
            end = text.len() - after.len() + 1;
        }
        kept.push_str(&text[from..start]);
        from = end;
    }
    kept.push_str(&text[from..]);
    *data = file.encode(&kept);
}

/// The unified diff of two text files, without regard to their line endings. Nothing is given if
/// their lines are the same, or if one is not text.
fn text_diff(
    old_name: &str,
    new_name: &str,
    old: &[u8],
    new: &[u8],
    context: usize,
) -> Vec<String> {
    let lines = |data| {
        let text = decode(data)?.text;
        Some(
            text.lines()
                .flat_map(|line| [line, "\n"])
                .collect::<String>(),
        )
    };
    let (Some(old), Some(new)) = (lines(old), lines(new)) else {
        return Vec::new();
    };
    TextDiff::from_lines(&old, &new)
        .unified_diff()
        .context_radius(context)
        .header(&format!("old/{old_name}"), &format!("new/{new_name}"))
        .to_string()
        .lines()
        .map(str::to_owned)
        .collect()
}
