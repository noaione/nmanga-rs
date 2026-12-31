//! The images of an EPUB, in the order of its pages.

use std::fs;
use std::path::Path;

use cetak_buku_epub::Book;
use cetak_buku_epub::page::{Shown, read_page};
use cetak_buku_epub::path::resolve;
use nmanga_core::cancel::CancelToken;
use nmanga_core::export::write_bytes;
use nmanga_image::codec;

use super::EpubError;

/// What [`extract`] did.
#[derive(Debug, Default)]
pub struct Extracted {
    /// How many files were written.
    pub written: usize,
    /// Files that were there already, and were left as they are.
    pub skipped: usize,
    /// Pages with text and no image.
    pub text_pages: Vec<String>,
    /// Blank pages that were not made, because no image of the book gives a size.
    pub unsized_pages: usize,
    /// Pages and images that the EPUB names, but that could not be read.
    pub missing: Vec<String>,
}

/// Writes the images of `epub` into `output` as `i_0000.ext` and so on, with their bytes as they
/// are. A blank page becomes a white image of the size of the one before it, or of the first one.
///
/// `progress` gets the number of pages done and the total. A number is
/// kept free for what could not be read, so that the others stay where they belong.
pub fn extract(
    epub: &Path,
    output: &Path,
    force: bool,
    cancel: &CancelToken,
    mut progress: impl FnMut(usize, usize),
) -> Result<Extracted, EpubError> {
    let mut book = Book::open(epub)?;
    fs::create_dir_all(output).map_err(|error| EpubError::Write {
        path: output.to_path_buf(),
        error,
    })?;

    let mut done = Extracted::default();
    let save = |done: &mut Extracted, name: String, data: &[u8]| {
        let path = output.join(name);
        if !force && path.symlink_metadata().is_ok() {
            done.skipped += 1;
            return Ok(());
        }
        write_bytes(&path, data).map_err(|error| EpubError::Write { path, error })?;
        done.written += 1;
        Ok::<_, EpubError>(())
    };
    let blank = |done: &mut Extracted, number: usize, size| {
        match codec::white_png(size) {
            Ok(data) => save(done, format!("i_{number:04}.png"), &data)?,
            Err(error) => done.missing.push(format!("blank page {number}: {error}")),
        }
        Ok::<_, EpubError>(())
    };

    let mut number = 0;
    let mut size = None;
    // Blank pages in front of the first image.
    let mut waiting = Vec::new();
    let pages = std::mem::take(&mut book.package.spine);
    for (at, page) in pages.iter().enumerate() {
        let found = match page {
            Ok(path) => match book.read(path) {
                Ok(Some(data)) => read_page(&data).map_err(|reason| format!("{path}: {reason}")),
                Ok(None) => Err(path.clone()),
                Err(error) => Err(error.to_string()),
            }
            .map(|found| (path, found)),
            Err(name) => Err(name.clone()),
        };
        match found {
            Err(problem) => {
                done.missing.push(problem);
                number += 1;
            }
            Ok((path, mut found)) => {
                if found.shown.is_empty() {
                    if found.text {
                        done.text_pages.push(path.clone());
                    } else {
                        found.shown.push(Shown::Placeholder);
                    }
                }
                for shown in found.shown {
                    let at = number;
                    number += 1;
                    let Shown::Image(link) = shown else {
                        match size {
                            Some(size) => blank(&mut done, at, size)?,
                            None => waiting.push(at),
                        }
                        continue;
                    };
                    let image = resolve(path, &link, |name| book.has(name));
                    let data = match &image {
                        Some(image) => book.read(image),
                        None => Ok(None),
                    };
                    let (Some(image), Ok(Some(data))) = (image, data) else {
                        // A `data:` link can be as long as an image.
                        let link: String = link.chars().take(80).collect();
                        done.missing.push(format!("{link} in {path}"));
                        continue;
                    };
                    let extension = Path::new(&image).extension().and_then(|e| e.to_str());
                    let name = match extension {
                        Some(extension) => format!("i_{at:04}.{}", extension.to_lowercase()),
                        None => format!("i_{at:04}"),
                    };
                    save(&mut done, name, &data)?;
                    // Such as an SVG, which has no size to take over.
                    if let Ok(image) = codec::open_bytes(data) {
                        size = Some(image.size());
                        for at in waiting.drain(..) {
                            blank(&mut done, at, image.size())?;
                        }
                    }
                }
            }
        }
        progress(at + 1, pages.len());
        cancel.check()?;
    }
    done.unsized_pages = waiting.len();
    Ok(done)
}
