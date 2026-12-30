//! Looking into a PDF, and changing its page boxes and images.
//!
//! `flpdf` writes the whole file again, as `qpdf` does. The data of images and other streams is
//! copied as it is, and a file that is encrypted but opens without a password stays encrypted.

mod below;
mod black;
mod fonts;
mod images;
mod ink;
mod jpeg;
mod marks;
mod overprint;
mod profile;
pub mod render;

use std::array;
use std::cell::OnceCell;
use std::io::{Cursor, Write};
use std::panic::resume_unwind;
use std::sync::Arc;
use std::thread::available_parallelism;

use flpdf::{
    DecodeLevel, EncryptedError, Error, ObjectHandle, PageDocumentHelper, PageObjectHelper, Pdf,
    PdfOpenOptions, PdfWriter,
};
use hayro::hayro_syntax::Pdf as Reader;

pub use black::BlackFix;
pub use images::{DrawnImage, Repeated};

/// Where `recrop` keeps the CropBox that a page had, as `npdf` does.
const ORIGINAL: &str = "/OriginalCropBox";

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("it cannot be read as a PDF")]
    Read(#[source] Error),
    #[error(
        "it needs a password\n\
         Remove it first, for example with `qpdf --password=WORD --decrypt in.pdf out.pdf`."
    )]
    NeedsPassword,
    #[error("its page tree is broken")]
    PageTree(#[source] Error),
    #[error("it cannot be written")]
    Write(#[source] Error),
    #[error("the renderer cannot read it")]
    Render,
    #[error("the content of page {0} cannot be read")]
    Content(u32, #[source] Error),
    #[error("page {0} has no usable {1}")]
    BadBox(u32, &'static str),
    #[error("nothing would be left of page {0}")]
    NothingLeft(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxKind {
    Crop,
    Media,
    Bleed,
    Trim,
    Art,
}

impl BoxKind {
    pub fn name(self) -> &'static str {
        &self.key()[1..]
    }

    fn key(self) -> &'static str {
        match self {
            Self::Crop => "/CropBox",
            Self::Media => "/MediaBox",
            Self::Bleed => "/BleedBox",
            Self::Trim => "/TrimBox",
            Self::Art => "/ArtBox",
        }
    }
}

/// A side of the page as the reader sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// What to do with the box of a page.
#[derive(Debug, Clone, Copy)]
pub enum Change {
    /// Points to add at the top, right, bottom and left that the reader sees.
    Expand([f64; 4]),
    /// On pages that are `factor` times wider than their box, give the side the margin of the
    /// other side.
    Widen { side: Side, factor: f64 },
}

/// Where a new CropBox comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropTo {
    Box(BoxKind),
    /// What all boxes of the page share.
    Smallest,
    /// The CropBox from before the first [`PdfFile::recrop`].
    Original,
}

/// The pages a change was meant for, counted from 1.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub changed: Vec<u32>,
    /// Pages that have no room left for the change, or not the box it needs. They are as they were.
    pub stuck: Vec<u32>,
}

/// The boxes that a page has or inherits, as they are written.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Boxes {
    pub media: Option<Rect>,
    pub crop: Option<Rect>,
    pub bleed: Option<Rect>,
    pub trim: Option<Rect>,
    pub art: Option<Rect>,
    /// The CropBox from before a `recrop`.
    pub original: Option<Rect>,
    /// How far a viewer turns the page clockwise, in degrees.
    pub turned: u32,
}

impl Boxes {
    /// What a viewer shows. The MediaBox is what limits the CropBox.
    pub fn visible(&self) -> Option<Rect> {
        let media = self.media?;
        let crop = self.crop.and_then(|crop| overlap(crop, media));
        Some(crop.unwrap_or(media)).filter(|&[x0, y0, x1, y1]| x0 < x1 && y0 < y1)
    }
}

/// A whole file, which can be hundreds of MB. Making an `Arc<[u8]>` of it would copy it.
#[derive(Clone)]
struct Data(Arc<Vec<u8>>);

impl AsRef<[u8]> for Data {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// An opened PDF.
pub struct PdfFile {
    data: Data,
    pdf: Pdf<Cursor<Data>>,
    pages: Vec<ObjectHandle>,
    repaired: bool,
    changed: bool,
    /// The file for the renderer, once that was needed. None if it cannot read it.
    reader: OnceCell<Option<Reader>>,
}

/// `[x0, y0, x1, y1]`, lower left corner first.
pub type Rect = [f64; 4];

impl PdfFile {
    pub fn open(data: Vec<u8>) -> Result<Self, PdfError> {
        Self::open_shared(Data(Arc::new(data)))
    }

    fn open_shared(data: Data) -> Result<Self, PdfError> {
        let options = PdfOpenOptions {
            // They would go to the terminal. `is_repaired` tells of them.
            suppress_warnings: true,
            ..PdfOpenOptions::default()
        };
        let mut pdf = Pdf::open_with_options(Cursor::new(data.clone()), options).map_err(
            |error| match error {
                Error::Encrypted(EncryptedError::BadPassword) => PdfError::NeedsPassword,
                error => PdfError::Read(error),
            },
        )?;
        let pages = PageDocumentHelper::new(&mut pdf)
            .get_all_pages()
            .map_err(PdfError::PageTree)?;
        Ok(Self {
            data,
            repaired: pdf.any_warnings(),
            pdf,
            pages,
            changed: false,
            reader: OnceCell::new(),
        })
    }

    /// The file as it was opened, for what only the renderer can tell.
    fn reader(&self) -> Option<&Reader> {
        let read = || Reader::new(Arc::new(self.data.clone())).ok();
        self.reader.get_or_init(read).as_ref()
    }

    pub fn page_count(&self) -> u32 {
        u32::try_from(self.pages.len()).unwrap_or(u32::MAX)
    }

    /// Calls `look` for each page, on several threads. An open file has to stay on its own thread, so
    /// each of them opens it again. They would not see changes, so with any it is only this one.
    fn each_page<T: Send>(
        &mut self,
        look: impl Fn(&mut Self, u32) -> Result<T, PdfError> + Sync,
    ) -> Result<Vec<T>, PdfError> {
        // More of them take longer to open than they save.
        const THREADS: usize = 4;
        let count = self.page_count();
        let threads = available_parallelism().map_or(1, |cores| cores.get().min(THREADS));
        if self.changed || threads == 1 || count < 16 {
            return (1..=count).map(|page| look(self, page)).collect();
        }
        let data = &self.data;
        let look = &look;
        let mut found = std::thread::scope(|scope| {
            let threads: Vec<_> = (1..=threads as u32)
                .map(|first| {
                    scope.spawn(move || {
                        let mut file = Self::open_shared(data.clone())?;
                        let pages = (first..=count).step_by(threads);
                        let found = pages.map(|page| (page, look(&mut file, page)));
                        Ok(found.collect::<Vec<_>>())
                    })
                })
                .collect();
            let mut found = Vec::new();
            for thread in threads {
                found.extend(thread.join().unwrap_or_else(|panic| resume_unwind(panic))?);
            }
            Ok(found)
        })?;
        found.sort_by_key(|&(page, _)| page);
        found.into_iter().map(|(_, found)| found).collect()
    }

    /// Whether the file is damaged, so that some of it had to be guessed.
    pub fn is_repaired(&self) -> bool {
        self.repaired
    }

    /// Whether it is signed, which a changed file no longer is.
    pub fn is_signed(&mut self) -> bool {
        self.pdf
            .signatures()
            .is_ok_and(|signatures| !signatures.is_empty())
    }

    /// What a page has or inherits for `key`.
    fn attribute(
        &mut self,
        page: &ObjectHandle,
        key: &str,
    ) -> Result<Option<ObjectHandle>, PdfError> {
        let value = PageObjectHelper::from_object_handle(page.clone(), &mut self.pdf)
            .get_attribute(key.as_bytes(), false)
            .map_err(PdfError::Read)?;
        let missing = value.try_is_null().map_err(PdfError::Read)?;
        Ok((!missing).then_some(value))
    }

    /// Boxes that make no sense are left out, as this is for looking at a file.
    pub fn boxes(&mut self, page: u32) -> Result<Boxes, PdfError> {
        let page = self.pages[page as usize - 1].clone();
        let mut read = |key| -> Result<Option<Rect>, PdfError> {
            Ok(self.attribute(&page, key)?.and_then(|value| rect(&value)))
        };
        Ok(Boxes {
            media: read(BoxKind::Media.key())?,
            crop: read(BoxKind::Crop.key())?,
            bleed: read(BoxKind::Bleed.key())?,
            trim: read(BoxKind::Trim.key())?,
            art: read(BoxKind::Art.key())?,
            original: read(ORIGINAL)?,
            turned: turns(self.attribute(&page, "/Rotate")?.as_ref()) as u32 * 90,
        })
    }

    /// Changes the `kind` box of `pages`, which count from 1 and have to exist.
    pub fn change(
        &mut self,
        pages: &[u32],
        kind: BoxKind,
        change: Change,
    ) -> Result<Outcome, PdfError> {
        let mut outcome = Outcome::default();
        for &number in pages {
            let page = self.pages[number as usize - 1].clone();
            let media = self
                .attribute(&page, BoxKind::Media.key())?
                .and_then(|value| rect(&value))
                .ok_or(PdfError::BadBox(number, "MediaBox"))?;
            // A missing box is the CropBox, and a missing CropBox is the MediaBox.
            let written = match self.attribute(&page, kind.key())? {
                None => self.attribute(&page, BoxKind::Crop.key())?,
                written => written,
            };
            let written = match written.filter(|_| kind != BoxKind::Media) {
                Some(value) => rect(&value).ok_or(PdfError::BadBox(number, kind.name()))?,
                None => media,
            };
            // What a viewer shows of it. The MediaBox is what limits the others.
            let shown = match kind {
                BoxKind::Media => media,
                _ => overlap(written, media).unwrap_or(media),
            };
            let turns = turns(self.attribute(&page, "/Rotate")?.as_ref());

            let new = match change {
                Change::Expand(seen) => {
                    // The sides of the unturned page, clockwise from the top.
                    let [top, right, bottom, left] =
                        array::from_fn(|side| seen[(side + turns) % 4]);
                    let [x0, y0, x1, y1] = shown;
                    let grown = [x0 - left, y0 - bottom, x1 + right, y1 + top].map(round);
                    let grown = match kind {
                        BoxKind::Media => {
                            Some(grown).filter(|&[x0, y0, x1, y1]| x0 < x1 && y0 < y1)
                        }
                        _ => overlap(grown, media.map(round)),
                    };
                    let grown = grown.ok_or(PdfError::NothingLeft(number))?;
                    if grown == shown.map(round) {
                        if seen != [0.0; 4] {
                            outcome.stuck.push(number);
                        }
                        continue;
                    }
                    grown
                }
                Change::Widen { side, factor } => {
                    let width = |[x0, y0, x1, y1]: Rect| {
                        if turns.is_multiple_of(2) {
                            x1 - x0
                        } else {
                            y1 - y0
                        }
                    };
                    // Halves of a page can be off by the last digit.
                    if width(media) + 0.001 < width(shown) * factor {
                        continue;
                    }
                    let seen = match side {
                        Side::Right => 1,
                        Side::Left => 3,
                    };
                    let side = (seen + 4 - turns) % 4;
                    // How far a side is from the same side of the MediaBox. `3 - side` is where
                    // the top, right, bottom or left is in a `Rect`.
                    let margin = |side: usize| (media[3 - side] - shown[3 - side]).abs();
                    let kept = margin((side + 2) % 4);
                    // Never inwards, which would cut into the page.
                    if kept + 0.001 >= margin(side) {
                        outcome.stuck.push(number);
                        continue;
                    }
                    let mut wide = shown;
                    wide[3 - side] = media[3 - side] + if side < 2 { -kept } else { kept };
                    wide.map(round)
                }
            };

            let new = ObjectHandle::array(new.map(ObjectHandle::real).to_vec());
            page.replace_key(kind.key().as_bytes(), new)
                .map_err(PdfError::PageTree)?;
            self.changed = true;
            outcome.changed.push(number);
        }
        Ok(outcome)
    }

    /// The box that a page has or inherits for `key`.
    fn rect(
        &mut self,
        page: &ObjectHandle,
        number: u32,
        key: &'static str,
    ) -> Result<Option<Rect>, PdfError> {
        self.attribute(page, key)?
            .map(|value| rect(&value).ok_or(PdfError::BadBox(number, &key[1..])))
            .transpose()
    }

    /// Changes what `pages` show to another of their boxes. They count from 1 and have to exist.
    ///
    /// The CropBox that a page had stays in the file for [`CropTo::Original`].
    pub fn recrop(&mut self, pages: &[u32], to: CropTo) -> Result<Outcome, PdfError> {
        let mut outcome = Outcome::default();
        for &number in pages {
            let page = self.pages[number as usize - 1].clone();
            let media = self
                .rect(&page, number, BoxKind::Media.key())?
                .ok_or(PdfError::BadBox(number, "MediaBox"))?;
            let crop = self
                .rect(&page, number, BoxKind::Crop.key())?
                .and_then(|crop| overlap(crop, media))
                .unwrap_or(media);
            let original = self.rect(&page, number, ORIGINAL)?;
            let new = match to {
                CropTo::Box(BoxKind::Media) => Some(media),
                CropTo::Box(kind) => self.rect(&page, number, kind.key())?,
                CropTo::Original => original,
                CropTo::Smallest => {
                    let mut shared = Some(crop);
                    for kind in [BoxKind::Bleed, BoxKind::Trim, BoxKind::Art] {
                        if let Some(other) = self.rect(&page, number, kind.key())? {
                            shared = shared.and_then(|shared| overlap(shared, other));
                        }
                    }
                    shared
                }
            };
            let Some(new) = new
                .and_then(|new| overlap(new, media))
                .map(|new| new.map(round))
            else {
                outcome.stuck.push(number);
                continue;
            };
            let write = |key: &str, rect: Rect| {
                let rect = ObjectHandle::array(rect.map(ObjectHandle::real).to_vec());
                page.replace_key(key.as_bytes(), rect)
            };
            let written = if to == CropTo::Original {
                page.remove_key(ORIGINAL.as_bytes())
            } else if new == crop.map(round) {
                continue;
            } else if original.is_none() {
                write(ORIGINAL, crop.map(round))
            } else {
                Ok(())
            };
            written
                .and_then(|()| write(BoxKind::Crop.key(), new))
                .map_err(PdfError::PageTree)?;
            self.changed = true;
            outcome.changed.push(number);
        }
        Ok(outcome)
    }

    /// Whether [`write`](Self::write) writes something else than what was opened.
    pub fn is_changed(&self) -> bool {
        self.changed
    }

    /// Writes the file, which is the same as before if nothing has changed.
    pub fn write(&mut self, mut out: impl Write + 'static) -> Result<(), PdfError> {
        if !self.changed {
            let written = out.write_all(self.data.as_ref()).and_then(|()| out.flush());
            return written.map_err(|error| PdfError::Write(error.into()));
        }
        let mut writer = self.writer();
        writer
            .set_output_writer(out)
            .and_then(|()| writer.write())
            .map_err(PdfError::Write)
    }

    fn written(&mut self) -> Result<Vec<u8>, PdfError> {
        let mut writer = self.writer();
        writer
            .set_output_memory()
            .and_then(|()| writer.write())
            .and_then(|()| writer.get_buffer())
            .map(|mut written| {
                // It grew while it was written, and is kept until the last page is drawn.
                written.shrink_to_fit();
                written
            })
            .map_err(PdfError::Write)
    }

    fn writer(&mut self) -> PdfWriter<'_, Cursor<Data>> {
        let mut writer = PdfWriter::new(&mut self.pdf);
        // Streams that have a filter stay as they are.
        writer.set_decode_level(DecodeLevel::None);
        writer
    }
}

fn number(object: &ObjectHandle) -> Option<f64> {
    let number = object.try_get_value_as_number().ok()??;
    number.is_finite().then_some(number)
}

fn rect(object: &ObjectHandle) -> Option<Rect> {
    if !object.try_is_array().ok()? {
        return None;
    }
    let corners = object.try_get_array_as_vector().ok()?;
    let corners: Vec<f64> = corners.iter().map(number).collect::<Option<_>>()?;
    let [a, b, c, d] = corners.try_into().ok()?;
    // The corners can be in any order.
    Some([a.min(c), b.min(d), a.max(c), b.max(d)])
}

/// What two boxes share, unless that is nothing.
fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let shared = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    Some(shared).filter(|&[x0, y0, x1, y1]| x0 < x1 && y0 < y1)
}

/// How many quarter turns clockwise a viewer turns the page. Other angles are ignored.
fn turns(rotate: Option<&ObjectHandle>) -> usize {
    match rotate.and_then(number).map(|angle| angle.rem_euclid(360.0)) {
        Some(90.0) => 1,
        Some(180.0) => 2,
        Some(270.0) => 3,
        _ => 0,
    }
}

/// To 4 decimals, without `-0`.
fn round(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0 + 0.0
}
