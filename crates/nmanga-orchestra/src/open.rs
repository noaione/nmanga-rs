//! PDF and EPUB files as sources, so that nobody has to export their pages first.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use nmanga_core::cancel::CancelToken;
use nmanga_core::number::format_page_numbers;
use nmanga_ebook::epub::EpubError;
use nmanga_ebook::epub::extract::extract;
use nmanga_ebook::pdf::PdfFile;
use nmanga_ebook::pdf::render::{Problems, RenderError, RenderedPage, Renderer};

use crate::nodes::{LoadEpub, LoadPdf};
use crate::run::{Observer, RunError, few};

/// A PDF whose pages are drawn by the workers, one at a time.
pub(crate) struct Pdf {
    renderer: Renderer,
    pub path: Arc<Path>,
    /// When it was written.
    pub time: SystemTime,
    /// The number that comes before those of the pages, if they count down.
    reversed: Option<u32>,
    problems: Mutex<Problems>,
}

impl Pdf {
    /// Opens it, and gives the pages to draw, in the order of their names.
    pub fn open(
        node: &str,
        path: &Path,
        settings: &LoadPdf,
        observer: &dyn Observer,
    ) -> Result<(Self, Vec<u32>), RunError> {
        let failed = |error: String| RunError::Node {
            node: node.to_owned(),
            text: format!("cannot read {}: {error}", path.display()),
        };
        let data = fs::read(path).map_err(|error| failed(error.to_string()))?;
        let mut document = PdfFile::open(data).map_err(|error| failed(error.to_string()))?;
        let total = document.page_count();
        let mut pages: Vec<u32> = match &settings.pages {
            Some(selection) => {
                let beyond = format_page_numbers(selection.beyond(total), Some(8));
                if !beyond.is_empty() {
                    observer.warning(&format!(
                        "`{node}`: there is no page {beyond}, there are {total}"
                    ));
                }
                selection.within(total)
            }
            None => (1..=total).collect(),
        };
        if pages.is_empty() {
            observer.warning(&format!("there are no pages in {}", path.display()));
        }
        if let Some(to) = settings.kind {
            let cropped = document.recrop(&pages, to);
            let stuck = cropped.map_err(|error| failed(error.to_string()))?.stuck;
            if !stuck.is_empty() {
                observer.warning(&format!(
                    "`{node}`: these pages do not have that `box`, so the usual one is used: {}",
                    format_page_numbers(stuck.iter().copied(), Some(8))
                ));
            }
        }
        if settings.reverse {
            pages.reverse();
        }
        let renderer = document.renderer(&pages, settings.options.clone());
        let time = fs::metadata(path).and_then(|metadata| metadata.modified());
        let pdf = Self {
            renderer: renderer.map_err(|error| failed(error.to_string()))?,
            path: path.into(),
            time: time.unwrap_or_else(|_| SystemTime::now()),
            reversed: settings.reverse.then_some(total + 1),
            problems: Mutex::default(),
        };
        Ok((pdf, pages))
    }

    /// Draws a page, and names it as `pdf render` does.
    pub fn draw(&self, number: u32) -> Result<(RenderedPage, String), RenderError> {
        let page = self.renderer.page(number)?;
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        problems.add(number, &page);
        let extension = if page.is_copy { "jpg" } else { "png" };
        let name = self.reversed.map_or(number, |after| after - number);
        Ok((page, format!("i_{name:04}.{extension}")))
    }

    /// What is not as it should be on the pages that were drawn.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *problems).texts()
    }
}

/// Saves the pages of an EPUB into a folder in `stash`, and gives that.
pub(crate) fn open_epub(
    (at, node): (usize, &str),
    path: &Path,
    settings: &LoadEpub,
    stash: &Path,
    cancel: &CancelToken,
    observer: &dyn Observer,
) -> Result<PathBuf, RunError> {
    let failed = |error: EpubError| match error {
        EpubError::Cancelled(cancelled) => cancelled.into(),
        error => RunError::Node {
            node: node.to_owned(),
            text: error.to_string(),
        },
    };
    // A page that is missing would go unnoticed in what is saved.
    let incomplete = |missing: &[String]| RunError::Node {
        node: node.to_owned(),
        text: format!(
            "not everything in {} could be read: {}",
            path.display(),
            few(missing)
        ),
    };
    let pages = stash.join(format!("{at}-pages"));
    if let Some(_render) = &settings.render {
        #[cfg(not(feature = "epub-render"))]
        return Err(RunError::NoBrowserSupport {
            node: node.to_owned(),
        });
        #[cfg(feature = "epub-render")]
        {
            use nmanga_ebook::epub::render::{render, unpack};

            let book = stash.join(format!("{at}-book"));
            unpack(path, &book).map_err(failed)?;
            let mut problem = None;
            let find = || {
                observer.find_browser().unwrap_or_else(|error| {
                    problem = Some(error);
                    None
                })
            };
            // A chapter of a novel gives all of its pages at once.
            let mut passed = 0;
            let found = render(&book, &pages, _render, cancel, find, |done, total| {
                if passed == 0 {
                    observer.pages_due(at, total);
                }
                for _ in passed..done {
                    observer.page_passed(at, 0);
                }
                passed = done;
            });
            if let Some(text) = problem {
                cancel.check()?;
                return Err(RunError::Node {
                    node: node.to_owned(),
                    text,
                });
            }
            let found = found.map_err(failed)?;
            if !found.failed.is_empty() {
                let failed = found.failed.iter();
                let failed: Vec<String> = failed
                    .map(|(page, reason)| format!("{page}: {reason}"))
                    .collect();
                return Err(incomplete(&failed));
            }
            if let Some((width, height)) = found.guessed {
                observer.note(
                    node,
                    &format!(
                        "the book does not say how large its pages are, so those with text are {width}x{height}"
                    ),
                );
            }
            if !found.blank.is_empty() {
                observer.warning(&format!(
                    "`{node}`: made pages with no image blank: {}",
                    few(&found.blank)
                ));
            }
        }
    } else {
        let found = extract(path, &pages, false, cancel, |_, _| {}).map_err(failed)?;
        if !found.missing.is_empty() {
            return Err(incomplete(&found.missing));
        }
        if !found.text_pages.is_empty() {
            observer.warning(&format!(
                "`{node}`: left out pages with text and no image, which `mode` `render` can draw: {}",
                few(&found.text_pages)
            ));
        }
        if found.unsized_pages > 0 {
            observer.warning(&format!(
                "`{node}`: left out blank pages, as no image gives a size for them"
            ));
        }
    }
    Ok(pages)
}
