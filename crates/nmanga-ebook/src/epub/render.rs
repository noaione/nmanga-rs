//! The pages of an unpacked EPUB as images, and what those that draw them share.
//!
//! A book is not trusted. Its scripts do not run, and a page only gets files from inside of the folder.

use std::fs;
use std::path::{Path, PathBuf};

use nmanga_core::cancel::CancelToken;
use nmanga_core::export::write_bytes;
use nmanga_image::codec::{self, Image};
use nmanga_image::levels::{self, Levels, PeakOptions};

pub use super::RenderOptions;
use super::paint::{Book, ENCRYPTION, Scramble, scrambled};
use super::{
    CONTAINER, EpubError, Node, Package, decode, get, read_package, resolve, rootfile, scan,
    unescape,
};

/// The widest and tallest that a page can be.
pub const MAX_SIDE: u32 = 16384;

/// Unpacks `epub` into `folder` for [`render`], which is made.
pub fn unpack(epub: &Path, folder: &Path) -> Result<(), EpubError> {
    let cannot = |error| EpubError::Open {
        path: epub.to_path_buf(),
        error,
    };
    let file = std::fs::File::open(epub).map_err(cannot)?;
    zip::ZipArchive::new(file)
        .and_then(|mut book| book.extract(folder))
        .map_err(|error| cannot(error.into()))
}

/// What [`render`] did.
#[derive(Debug, Default)]
pub struct Rendered {
    /// Pages that were drawn.
    pub rendered: usize,
    /// Pages with only an image, which is copied with its bytes.
    pub copied: usize,
    /// Files that were there already, and were left as they are.
    pub skipped: usize,
    /// How many pages the book has, also those that were not picked.
    pub total: usize,
    /// The size that pages with text got, if nothing in the book says one.
    pub guessed: Option<(u32, u32)>,
    /// Pages that could not be drawn, and why.
    pub failed: Vec<(String, String)>,
    /// The fonts of this computer that were used for text without its own, and what for.
    pub fonts: Vec<(String, String)>,
}

/// Writes the pages of the unpacked EPUB `book` into `output` as `i_0000.png` and so on. The
/// number is that of the page in the spine, also when one fails.
///
/// `progress` gets the number of pages done and the total, once for each page.
pub fn render(
    book: &Path,
    output: &Path,
    options: &RenderOptions,
    cancel: &CancelToken,
    mut progress: impl FnMut(usize, usize),
) -> Result<Rendered, EpubError> {
    let root = book.canonicalize().map_err(|error| EpubError::Open {
        path: book.to_path_buf(),
        error,
    })?;
    let broken = |name: &str, reason| EpubError::Document {
        path: book.to_path_buf(),
        name: name.to_owned(),
        reason,
    };
    let container = text(&root, CONTAINER)?;
    let package_path = rootfile(&container).map_err(|reason| broken(CONTAINER, reason))?;
    let exists = |name: &str| inside(&root, name).is_some();
    let package = read_package(&text(&root, &package_path)?, &package_path, exists)
        .map_err(|reason| broken(&package_path, reason))?;
    let locked = scrambled(&root);
    let is_locked = |path: &&String| locked.get(*path) == Some(&Scramble::Unknown);
    if let Some(name) = package.spine.iter().flatten().find(is_locked) {
        return Err(EpubError::Protected {
            path: book.to_path_buf(),
            kind: match read(&root, ENCRYPTION).and_then(|data| decode(&data)) {
                Some(found) if found.text.contains("readium.org/2014/01/lcp") => " (LCP)",
                _ => "",
            },
            name: name.clone(),
        });
    }
    fs::create_dir_all(output).map_err(|error| EpubError::Write {
        path: output.to_path_buf(),
        error,
    })?;

    let drawn = Book::new(&root, &package, output, options);
    let (mut made, total) = drawn.paint(cancel, &mut progress)?;
    let mut done = Rendered {
        fonts: drawn.fonts(),
        guessed: drawn.guessed(),
        total,
        ..Rendered::default()
    };
    // They are not always finished in order.
    made.sort_by_key(|(number, _)| *number);
    for (_, made) in made {
        match made {
            Made::Rendered => done.rendered += 1,
            Made::Copied => done.copied += 1,
            Made::Skipped => done.skipped += 1,
            Made::Failed(page, reason) => done.failed.push((page, reason)),
        }
    }
    Ok(done)
}

/// The size of most pages that are only an image, as no EPUB says how large its pages are. Those that go
/// over two pages do not count.
pub(super) fn page_size(root: &Path, package: &Package) -> Option<(u32, u32)> {
    let sizes: Vec<(u32, u32)> = package
        .spine
        .iter()
        .flatten()
        .filter_map(|path| {
            let data = read(root, path)?;
            let data = match decode(&data).and_then(|found| only_image(&found.text)) {
                Some(link) => read(root, &resolve(path, &link, |_| true)?)?,
                None => data,
            };
            let size = codec::open_bytes(data).ok()?.size();
            (size.0 < size.1).then_some(size)
        })
        .collect();
    most_common(&sizes)
}

/// A size that at least half of all have, give or take 2%.
fn most_common(sizes: &[(u32, u32)]) -> Option<(u32, u32)> {
    let near = |a: u32, b: u32| f64::from(a.abs_diff(b)) <= f64::from(a) * 0.02;
    let same = |one: (u32, u32)| sizes.iter().filter(move |&&other| other == one).count();
    let around = |one: (u32, u32)| {
        let near = |other: &&(u32, u32)| near(one.0, other.0) && near(one.1, other.1);
        sizes.iter().filter(near).count()
    };
    let best = sizes
        .iter()
        .max_by_key(|&&one| (around(one), same(one), one))?;
    (around(*best) * 2 >= sizes.len()).then_some(*best)
}

/// Whether the page with this number from 0 is one to draw.
pub(super) fn is_picked(options: &RenderOptions, number: usize) -> bool {
    let pages = options.pages.as_ref();
    pages.is_none_or(|pages| u32::try_from(number + 1).is_ok_and(|number| pages.contains(number)))
}

/// What became of a page.
pub(super) enum Made {
    Rendered,
    Copied,
    Skipped,
    Failed(String, String),
}

pub(super) fn save(target: &Path, data: &[u8]) -> Result<(), EpubError> {
    write_bytes(target, data).map_err(|error| EpubError::Write {
        path: target.to_path_buf(),
        error,
    })
}

/// The file at `path` in the book, which has no `..`. Nothing is given for one that is linked from
/// outside of the folder.
pub(super) fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let found = root.join(path).canonicalize().ok()?;
    (found.starts_with(root) && found.is_file()).then_some(found)
}

pub(super) fn read(root: &Path, path: &str) -> Option<Vec<u8>> {
    fs::read(inside(root, path)?).ok()
}

/// A file that has to be there and be text.
fn text(root: &Path, name: &str) -> Result<String, EpubError> {
    let (path, name) = (root.to_path_buf(), name.to_owned());
    let Some(file) = inside(root, &name) else {
        return Err(EpubError::NotThere { path, name });
    };
    match fs::read(file) {
        Ok(data) => match decode(&data) {
            Some(found) => Ok(found.text),
            None => Err(EpubError::Document {
                path,
                name,
                reason: "it is not UTF-8 or UTF-16".into(),
            }),
        },
        Err(error) => Err(EpubError::Read { path, name, error }),
    }
}

/// The link of the image of a page that shows nothing else.
pub(super) fn only_image(text: &str) -> Option<String> {
    let mut links = Vec::new();
    let mut other = false;
    scan(text, |around, node| {
        let hidden = |name: &str| matches!(name, "head" | "script" | "style" | "title");
        if around.iter().any(|&name| hidden(name)) {
            return;
        }
        match node {
            Node::Element {
                name, attributes, ..
            } => match name {
                "img" => links.push(get(attributes, "src")),
                "image" => {
                    links.push(get(attributes, "href").or_else(|| get(attributes, "xlink:href")))
                }
                // Only an `svg` with an image in it gets past the check for one link.
                "a" | "base" | "body" | "br" | "div" | "figure" | "head" | "html" | "link"
                | "main" | "meta" | "p" | "picture" | "script" | "section" | "source" | "span"
                | "style" | "svg" | "title" => {}
                _ => other = true,
            },
            Node::Text(found) => other |= !found.trim().is_empty(),
            Node::Reference(entity) => {
                other |= !unescape(&format!("&{entity};")).trim().is_empty();
            }
            Node::End { .. } => {}
        }
    })
    .ok()?;
    match <[_; 1]>::try_from(links) {
        Ok([link]) if !other => link.filter(|link| !link.trim().is_empty()),
        _ => None,
    }
}

pub(super) fn say(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The levels that `flat`, what is on top of an image on white, needs to be black.
pub(super) fn levels_of(
    flat: &Image,
    options: &PeakOptions,
    offset: i64,
) -> Result<Option<Levels>, String> {
    let peaks = levels::measure(flat, options).map_err(say)?.peaks;
    let dark = peaks.black > 0 && peaks.black <= u16::from(options.upper_limit);
    let gamma = levels::gamma(peaks).filter(|_| dark);
    Ok(gamma.map(|gamma| Levels {
        black: levels::black_point(peaks, offset),
        white: u8::MAX,
        gamma,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(head: &str, body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\">\
             <head><title>t</title>{head}</head>\n<body>{body}</body></html>"
        )
    }

    #[test]
    fn only_a_page_with_nothing_but_one_image_is_copied() {
        let found = |body| only_image(&page("<style>p {}</style>", body));
        for body in [
            r#"<div><a href="x"><img src="a.jpg" alt="words"/></a></div>"#,
            r#"<p>&#160; </p><!-- no --><script>words</script><img src="a.jpg"/>"#,
            r#"<svg viewBox="0 0 1 1"><title>words</title><image xlink:href="a.jpg"/></svg>"#,
        ] {
            assert_eq!(found(body).as_deref(), Some("a.jpg"), "{body}");
        }
        for body in [
            r#"<img src="a.jpg"/><p>overlay text</p>"#,
            r#"<img src="a.jpg"/>&amp;"#,
            r#"<img src="a.jpg"/><img src="b.jpg"/>"#,
            r#"<svg><image href="a.jpg"/><text/></svg>"#,
            r#"<div style="background-image: url(a.jpg)"></div>"#,
            r#"<img src=""/>"#,
            "<img/>",
        ] {
            assert_eq!(found(body), None, "{body}");
        }
    }

    #[test]
    fn most_images_give_the_size_of_a_page() {
        for (sizes, found) in [
            (&[][..], None),
            (&[(1400, 1990)], Some((1400, 1990))),
            // All are near to the one in the middle, and the most have the last one.
            (
                &[
                    (1400, 1965),
                    (1400, 1980),
                    (1400, 1991),
                    (1400, 1980),
                    (9, 10),
                ],
                Some((1400, 1980)),
            ),
            (&[(10, 20), (30, 50), (60, 90)], None),
            (&[(10, 20), (30, 50), (30, 50), (60, 90)], Some((30, 50))),
        ] {
            assert_eq!(most_common(sizes), found, "{sizes:?}");
        }
    }
}
