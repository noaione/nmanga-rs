//! Changing the page boxes of a PDF, from `pdfs.py`.
//!
//! The change is appended to the file as an incremental update, so every byte that was there is
//! still there: outlines, metadata, attachments, tags and the old object streams. A file that
//! is encrypted but opens without a password stays encrypted, as `lopdf` encrypts what it adds.

use std::array;
use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};

use lopdf::xref::XrefRecovery;
use lopdf::{Dictionary, Document, IncrementalDocument, Object, ObjectId, StringFormat};

/// Offsets are 32 bits in `lopdf`, and the update goes after the file.
const MAX_BYTES: usize = u32::MAX as usize - (1 << 28);

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("it cannot be read as a PDF")]
    Read(#[from] lopdf::Error),
    #[error(
        "it needs a password\n\
         Remove it first, for example with `qpdf --password=WORD --decrypt in.pdf out.pdf`."
    )]
    NeedsPassword,
    #[error(
        "its cross-reference table is broken\n\
         Repair it first, for example with `qpdf in.pdf out.pdf`."
    )]
    Damaged,
    #[error("its page tree is broken")]
    PageTree,
    #[error("it is too large, the limit is a little under 4 GiB")]
    TooLarge,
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
        match self {
            Self::Crop => "CropBox",
            Self::Media => "MediaBox",
            Self::Bleed => "BleedBox",
            Self::Trim => "TrimBox",
            Self::Art => "ArtBox",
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

/// The pages a change was meant for, counted from 1.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Outcome {
    pub changed: Vec<u32>,
    /// Pages that have no room left for the change, so they are as they were.
    pub stuck: Vec<u32>,
}

/// A page and what it inherits from the page tree.
#[derive(Debug, Clone, Default)]
struct Page {
    id: ObjectId,
    media: Option<Object>,
    crop: Option<Object>,
    rotate: Option<Object>,
}

/// An opened PDF.
pub struct PdfFile {
    document: IncrementalDocument,
    pages: Vec<Page>,
}

/// `[x0, y0, x1, y1]`, lower left corner first.
type Rect = [f64; 4];

impl PdfFile {
    pub fn open(mut data: Vec<u8>) -> Result<Self, PdfError> {
        if data.len() > MAX_BYTES {
            return Err(PdfError::TooLarge);
        }
        // Offsets count from the header, so whatever is in front of it has to go.
        let header = data.windows(5).position(|window| window == b"%PDF-");
        data.drain(..header.unwrap_or(0));
        let document = Document::load_mem(&data)?;
        // Still there when the empty password did not open it, so nothing was read.
        if document.trailer.has(b"Encrypt") {
            return Err(PdfError::NeedsPassword);
        }
        // A rebuilt table has no place the update could point back to.
        if document.xref_recovery == Some(XrefRecovery::Reconstructed) {
            return Err(PdfError::Damaged);
        }
        let pages = pages(&document)?;
        let document = IncrementalDocument::create_from(data, document);
        Ok(Self { document, pages })
    }

    pub fn page_count(&self) -> u32 {
        u32::try_from(self.pages.len()).unwrap_or(u32::MAX)
    }

    /// Whether there is a signature field, whose signature no longer covers the whole file.
    pub fn is_signed(&self) -> bool {
        let objects = &self.document.get_prev_documents().objects;
        objects.values().any(|object| {
            let kind = object.as_dict().and_then(|field| field.get(b"FT"));
            kind.and_then(Object::as_name)
                .is_ok_and(|kind| kind == b"Sig")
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
            let page = &self.pages[number as usize - 1];
            let id = page.id;
            let document = self.document.get_prev_documents();
            let media =
                rect(document, page.media.as_ref()).ok_or(PdfError::BadBox(number, "MediaBox"))?;
            let own = match kind {
                BoxKind::Media => None,
                BoxKind::Crop => page.crop.as_ref(),
                _ => {
                    let own = document.get_dictionary(id)?.get(kind.name().as_bytes());
                    own.ok().filter(|object| !object.is_null())
                }
            };
            // A missing box is the CropBox, and a missing CropBox is the MediaBox.
            let fallback = match kind {
                BoxKind::Media | BoxKind::Crop => None,
                _ => page.crop.as_ref(),
            };
            let written = match own.or(fallback) {
                Some(object) => {
                    rect(document, Some(object)).ok_or(PdfError::BadBox(number, kind.name()))?
                }
                None => media,
            };
            // What a viewer shows of it. The MediaBox is what limits the others.
            let shown = match kind {
                BoxKind::Media => media,
                _ => overlap(written, media).unwrap_or(media),
            };
            let turns = turns(document, page.rotate.as_ref());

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

            self.document.opt_clone_object_to_new_document(id)?;
            let dictionary = self
                .document
                .new_document
                .get_object_mut(id)?
                .as_dict_mut()?;
            dictionary.set(kind.name(), new.map(Object::Real).to_vec());
            outcome.changed.push(number);
        }
        Ok(outcome)
    }

    /// Writes the file as it was, followed by what has changed.
    pub fn write(&mut self, out: &mut dyn Write) -> io::Result<()> {
        if self.document.new_document.objects.is_empty() {
            return out.write_all(self.document.get_prev_documents_bytes());
        }
        let trailer = &mut self.document.new_document.trailer;
        // Left from a cross-reference stream, and the new one is not compressed.
        trailer.remove(b"DecodeParms");
        renew_id(trailer);
        let mut out = out;
        self.document.save_to(&mut out)
    }
}

/// The first part of the ID names the document and the second one this version of it.
fn renew_id(trailer: &mut Dictionary) {
    let Ok(Object::Array(id)) = trailer.get_mut(b"ID") else {
        return;
    };
    if let Some(version) = id.get_mut(1) {
        // Seeded from the system's random numbers, so no crate for those is needed.
        let random = RandomState::new();
        let bytes = [random.hash_one(0_u8), random.hash_one(1_u8)].map(u64::to_be_bytes);
        *version = Object::String(bytes.concat(), StringFormat::Hexadecimal);
    }
}

/// The pages in order, with what they inherit. `lopdf` has a walk of its own, but it leaves out
/// pages without a `/Type`, which would shift the page numbers.
fn pages(document: &Document) -> Result<Vec<Page>, PdfError> {
    let root = document.catalog()?.get(b"Pages")?.as_reference()?;
    let mut pages = Vec::new();
    let mut seen = HashSet::new();
    let mut stack = vec![Page {
        id: root,
        ..Page::default()
    }];
    while let Some(mut page) = stack.pop() {
        let node = document
            .get_dictionary(page.id)
            .map_err(|_| PdfError::PageTree)?;
        for (slot, key) in [
            (&mut page.media, "MediaBox"),
            (&mut page.crop, "CropBox"),
            (&mut page.rotate, "Rotate"),
        ] {
            match node.get(key.as_bytes()) {
                Ok(value) if !value.is_null() => *slot = Some(value.clone()),
                _ => {}
            }
        }
        let Ok(kids) = node.get_deref(b"Kids", document) else {
            pages.push(page);
            continue;
        };
        // Also stops a tree that goes in a circle.
        if !seen.insert(page.id) {
            return Err(PdfError::PageTree);
        }
        for kid in kids.as_array()?.iter().rev() {
            stack.push(Page {
                id: kid.as_reference().map_err(|_| PdfError::PageTree)?,
                ..page.clone()
            });
        }
    }
    Ok(pages)
}

fn number(document: &Document, object: &Object) -> Option<f64> {
    let (_, object) = document.dereference(object).ok()?;
    let number = match object {
        Object::Integer(number) => *number as f64,
        Object::Real(number) => *number,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn rect(document: &Document, object: Option<&Object>) -> Option<Rect> {
    let (_, object) = document.dereference(object?).ok()?;
    let [a, b, c, d] = object.as_array().ok()?.as_slice() else {
        return None;
    };
    let [a, b, c, d] = [a, b, c, d].map(|value| number(document, value));
    let (a, b, c, d) = (a?, b?, c?, d?);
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
fn turns(document: &Document, rotate: Option<&Object>) -> usize {
    let degrees = rotate.and_then(|object| number(document, object));
    match degrees.map(|degrees| degrees.rem_euclid(360.0)) {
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
