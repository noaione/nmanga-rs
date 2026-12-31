//! What is shared by the EPUB commands. `cetak-buku-epub` reads the books.

use std::io;
use std::path::PathBuf;

use nmanga_core::number::PageSelection;

pub mod diff;
pub mod extract;
pub mod merge;
mod paint;
pub mod render;

/// How `render` draws.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderOptions {
    /// The width and height of a page that does not give them. `None` is the size that
    /// most of the pages have that are only an image.
    pub default_size: Option<(u32, u32)>,
    /// How many pixels an inch has, for pages that no image gives a size in pixels. A page with text is 6
    /// inches high, and has as many pixels as `default_size` without this.
    pub dpi: Option<f64>,
    /// How large text is that goes on as many pages as it needs, where 1 is what the book says.
    pub scale: f64,
    /// How much room is around such text, as a part of the width of the page.
    pub margin: f64,
    /// The pages to draw by their numbers in the result, or all of them.
    pub pages: Option<PageSelection>,
    /// Make text black that is the dark gray of black ink on paper.
    pub fix_black: bool,
    /// Replace files that are there already.
    pub force: bool,
}

impl RenderOptions {
    /// 8% leaves about 57 letters in a line. 6% looks cramped, and 10% loses a line.
    pub const MARGIN: f64 = 0.08;
}

/// Why an EPUB could not be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error(transparent)]
    Book(#[from] cetak_buku_epub::EpubError),
    #[error("cannot write {}: {error}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cancelled")]
    Cancelled(#[from] nmanga_core::cancel::Cancelled),
    #[error(transparent)]
    Merge(#[from] merge::MergeError),
    #[error(
        "{} is protected against copies{kind}, so nobody but the app of its shop can read {name}",
        path.display()
    )]
    Protected {
        path: PathBuf,
        /// What does that, in brackets, if it is known.
        kind: &'static str,
        name: String,
    },
}
