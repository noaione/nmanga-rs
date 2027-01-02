//! What is shared by the EPUB commands. `cetak-buku-epub` reads the books.

use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;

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
    /// What text without a font in the book is drawn with. Each one is tried before the next one, for each
    /// character, and the usual ones after all of them.
    pub fonts: Vec<Font>,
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

/// A font that the user chose, as `Literata`, `sans-serif=Inter` or `Wild Words=fonts/a.ttf`.
#[derive(Debug, Clone, PartialEq)]
pub struct Font {
    /// What it stands for: `serif` and the like, or a font that the book asks for and does not have.
    pub family: String,
    pub source: FontSource,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FontSource {
    /// The name of an installed font.
    Installed(String),
    File(PathBuf),
}

impl Font {
    /// The file, if it is one that is not there.
    pub fn missing(&self) -> Option<&Path> {
        match &self.source {
            FontSource::File(path) if !path.is_file() => Some(path),
            _ => None,
        }
    }
}

impl FromStr for Font {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let has_folder = |text: &str| text.contains(['/', '\\']);
        let (family, font) = match text.split_once('=') {
            // This one is in the path of a file.
            Some((before, _)) if has_folder(before) => ("serif", text),
            Some(parts) => parts,
            // Text without any font has this one.
            None => ("serif", text),
        };
        let (family, font) = (family.trim(), font.trim());
        if family.is_empty() || font.is_empty() {
            return Err("not a font, such as `Literata` or `sans-serif=Inter.ttf`".into());
        }
        let extension = Path::new(font).extension();
        let is_file = extension.is_some_and(|extension| {
            ["ttf", "otf", "ttc", "otc", "woff", "woff2"]
                .iter()
                .any(|one| extension.eq_ignore_ascii_case(one))
        });
        Ok(Self {
            family: family.to_owned(),
            source: match is_file || has_folder(font) {
                true => FontSource::File(font.into()),
                false => FontSource::Installed(font.to_owned()),
            },
        })
    }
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
    #[error("{0}")]
    Font(String),
    #[error("cancelled")]
    Cancelled(#[from] nmanga_core::cancel::Cancelled),
    #[error(transparent)]
    Merge(#[from] merge::MergeError),
    #[error(transparent)]
    Archive(#[from] nmanga_core::archive::ArchiveError),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_has_a_family_and_a_name_or_file() {
        let name = |name: &str| FontSource::Installed(name.into());
        let file = |path: &str| FontSource::File(path.into());
        for (text, family, source) in [
            ("Source Serif 4", "serif", name("Source Serif 4")),
            ("sans-serif = Inter", "sans-serif", name("Inter")),
            ("Wild Words=a.TTF", "Wild Words", file("a.TTF")),
            ("fonts/a", "serif", file("fonts/a")),
            ("./a=b.otf", "serif", file("./a=b.otf")),
        ] {
            let family = family.to_owned();
            assert_eq!(text.parse(), Ok(Font { family, source }), "{text}");
        }
        for text in ["", " ", "=Inter", "serif="] {
            assert!(text.parse::<Font>().is_err(), "{text}");
        }
    }
}
