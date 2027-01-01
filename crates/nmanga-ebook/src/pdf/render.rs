//! The pages of a PDF as images.
//!
//! A page that is only one stored JPEG gives that file. Others are drawn by `hayro`, on the pixels
//! of the images on the page. At any other size, or moved by a part of a pixel, an image would
//! have to be scaled, and that makes its edges soft.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flpdf::{DecodeLevel, ObjectHandle, ObjectRef, PageDocumentHelper};
use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{
    ClipPath, Context, Device, DrawMode, DrawProps, Image as PdfImage, ImageData, ImageDrawProps,
    InterpreterCache, InterpreterSettings, InterpreterWarning, Path, RenderContent,
    TransparencyGroup, interpret_page,
};
use hayro::hayro_syntax::Pdf as Reader;
use hayro::hayro_syntax::object::{ObjectIdentifier, Stream};
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::kurbo::{Affine, Rect};
use hayro::vello_cpu::{PixmapMut, RasterizerSettings, RenderContext, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use nmanga_core::number::format_page_numbers;
use nmanga_image::codec::{
    Image, ImageError, chop, encode_png_fast, encode_png_fast_packed, from_pixels, open_bytes,
    rgb8, to_gray,
};
use nmanga_image::color::{Model, detect};
use nmanga_image::optimize::{Colors, jpeg_to_gray, optimize_page};
use nmanga_image::posterize::{
    AutoPosterize, BandingLimits, Method, auto_bits, by_bits, by_bits_checked, by_light,
};
use nmanga_image::resize::{ResizeTarget, resize};

use super::below::{is_two_tone, only_scan};
use super::black::is_stencil;
use super::fonts::Fonts;
pub use super::fonts::{ReplacedFont, Replacement};
use super::images::{CLOSE, Content, Drawn, Matrix, around};
use super::ink;
use super::jpeg::{self, Jpeg, is_srgb};
use super::marks::has_marks;
use super::{PdfError, PdfFile, number};

/// The least for a page without images. Text is all there is on it, and has no pixels of its own.
const DEFAULT_DPI: f64 = 600.0;
/// Text and lines are drawn with at least this, also on top of an image that has less.
const TEXT_DPI: f64 = 300.0;
/// The long side of the largest page that is one, which is A2. The size of a larger one says nothing:
/// some files have one point for each pixel of their images.
const LARGEST_PAGE: f64 = 1684.0;
/// The long side of a usual page in a book, which is A5.
const USUAL_PAGE: f64 = 595.0;
/// The next one takes nearly four times as long for files that are a tenth smaller. `optimize` can still
/// do that later.
const PNG_LEVEL: u8 = 0;
/// 16 shades are what a PNG can hold in half of the space. More still make it smaller, up to 64.
const FEW_BITS: RangeInclusive<u8> = 4..=6;
/// What a scan in black and white gets if blocks of 2x2 pixels become one.
const FEW_SHADES: u8 = 5;
/// Each part of a scan takes as long as the whole page.
const MOST_PARTS: usize = 8;
/// The model answers the same for a small page, and much faster.
const MODEL_DPI: f64 = 150.0;
/// How far red, green and blue can be apart in a gray page. JPEG adds as much to one that is stored in
/// color. In three books with 366 of those, gray pages had up to 11, and the others more than 32.
const FAINT: u8 = 12;
/// How many rows are drawn at once. The colors of so few stay in the cache of the processor, where
/// those of a whole page would be hundreds of MB.
const BAND: u16 = 256;
/// More pixels than this need several GB for a single page. A3 with 1200 DPI has 279 million.
const MOST_PIXELS: f64 = 500_000_000.0;

#[derive(Debug, thiserror::Error)]
pub enum RenderError {
    #[error("the page would have {0}x{1} pixels, which is too large\nUse a lower --max-dpi.")]
    TooLarge(u32, u32),
    #[error("the page has no size")]
    NoSize,
    #[error(transparent)]
    Image(#[from] ImageError),
}

/// How pages are drawn and saved.
#[derive(Clone)]
pub struct Options {
    /// The most dots per inch of a page.
    pub most: Option<f64>,
    /// Whether `most` is also for pages that are only one image, which else keep their pixels.
    pub shrink_scans: bool,
    /// Like `most`, for all pages in color.
    pub most_in_color: Option<f64>,
    /// How much of a page the sharpest images have to cover to count, from 0 to 1, so that a logo
    /// does not.
    pub coverage: f64,
    /// Whether black ink becomes real black, see [`PdfFile::fix_black`].
    pub black: bool,
    /// Whether spot inks are mixed with what is below them, on pages that ask for it.
    pub overprint: bool,
    /// Whether a page that is only one JPEG gives that file.
    pub copy: bool,
    /// Says which pages in color only look gray, to save them as that.
    pub model: Option<Arc<Model>>,
    pub shades: Shades,
    /// Whether to make the PNG files small. Without it they are for pages that are changed again.
    pub optimize: bool,
}

/// How many shades a gray page has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shades {
    All,
    /// 5 or 16 for scans in black and white that got smaller, if they still look the same, and all for others.
    Usual,
    /// As many as fit in these bits, from 1 to 8.
    Bits(u8),
    /// From 16 to 64, the fewest with which the page still looks the same, or all.
    Auto,
}

pub struct RenderedPage {
    /// A PNG, or the stored JPEG that is the whole page.
    pub data: Vec<u8>,
    pub is_copy: bool,
    pub size: (u32, u32),
    pub dpi: f64,
    pub is_gray: bool,
    /// Whether a font or an image could not be read, so something is missing.
    pub is_incomplete: bool,
    /// Fonts that are neither in the PDF nor installed.
    pub replaced: Vec<ReplacedFont>,
}

/// What is not as it should be on the pages that were drawn.
#[derive(Default)]
pub struct Problems {
    incomplete: Vec<u32>,
    fonts: BTreeMap<ReplacedFont, Vec<u32>>,
}

impl Problems {
    pub fn add(&mut self, number: u32, page: &RenderedPage) {
        self.incomplete.extend(page.is_incomplete.then_some(number));
        for font in &page.replaced {
            self.fonts.entry(font.clone()).or_default().push(number);
        }
    }

    /// What to tell of them, with up to a few page numbers each.
    pub fn texts(mut self) -> Vec<String> {
        // They are not always drawn in order.
        self.incomplete.sort_unstable();
        let mut texts = Vec::new();
        if !self.fonts.is_empty() {
            let mut text = "some fonts are not in the PDF and not installed, so their text looks \
                            different:"
                .to_owned();
            for (ReplacedFont { name, by }, mut pages) in self.fonts {
                pages.sort_unstable();
                let by = match by {
                    Replacement::Installed(other) => format!("drawn with {other}"),
                    Replacement::BuiltIn => "drawn with a built-in font".to_owned(),
                    Replacement::Nothing => "no installed font has its letters".to_owned(),
                };
                let pages = format_page_numbers(pages, Some(8));
                text += &format!("\n{name}: {by}, on {pages}");
            }
            texts.push(text);
        }
        if !self.incomplete.is_empty() {
            let count = self.incomplete.len();
            texts.push(format!(
                "a font, an image or something else could not be read on {count} page{}: {}",
                if count == 1 { "" } else { "s" },
                format_page_numbers(self.incomplete, Some(8))
            ));
        }
        texts
    }
}

/// How to draw a page.
struct Plan {
    /// A JPEG that is as large as the page. It is the page if that is a scan, or looks the same.
    copy: Option<ObjectIdentifier>,
    /// An image to line up with: where it is, and its size in pixels.
    image: Option<(Matrix, [u32; 2])>,
    /// Of that image.
    dpi: Option<f64>,
    /// Whether the page is only that image.
    is_scan: bool,
    /// Whether there are no others below it either.
    is_alone: bool,
    /// Whether that image has only black and white.
    is_bilevel: bool,
    /// Whether that image has the four inks, of which black may be the only one that is used.
    is_ink: bool,
    /// Whether it is the only image and gray, or all images are stencils, and all else is painted on top.
    is_below: bool,
    /// How many dots become one of the image, for text on an image with few of them.
    times: f64,
    /// Whether its content could only be read in part.
    is_damaged: bool,
    /// Whether it can be another one after the colors of the file were changed: a copy needs the new
    /// number of its image, and may only be one now. Mixed inks are not a plain image.
    can_change: bool,
}

/// All that is needed of what is on a page, as reading that is slow.
struct Look {
    plan: Plan,
    /// The images that [`Plan::is_below`] is about.
    below: Vec<ObjectRef>,
    is_stencil: bool,
    /// Whether a spot ink is on top of others.
    is_over: bool,
    /// None if one has no number.
    fonts: Option<Vec<ObjectRef>>,
}

/// Draws the pages of a PDF, also many at the same time.
pub struct Renderer {
    reader: Reader,
    /// The same without the images that are below all else. None if there are none.
    tops: Option<Reader>,
    /// Where each page is in the ones below.
    places: HashMap<u32, usize>,
    plans: Vec<Plan>,
    fonts: Fonts,
    /// For pages without images. None if the book has none at all.
    dpi: Option<f64>,
    options: Options,
}

impl PdfFile {
    /// Draws `pages`, which count from 1 and have to exist. They get the resolution of their images,
    /// up to what the options say.
    pub fn renderer(mut self, pages: &[u32], options: Options) -> Result<Renderer, PdfError> {
        let wanted: BTreeSet<u32> = pages.iter().copied().collect();
        let whole = self.data.clone();
        // All that follows takes as long as the file is large. If it cannot be cut, that is still
        // no reason to not show it.
        let mut is_cut = !self.changed && wanted.len() < self.pages.len();
        if is_cut {
            self = match self.only(&wanted) {
                Ok(small) => small,
                Err(_) => {
                    is_cut = false;
                    Self::open_shared(whole.clone())?
                }
            };
        }
        let places = match is_cut {
            true => wanted.into_iter().zip(0..).collect(),
            false => (1..=self.page_count()).zip(0..).collect(),
        };
        let looks = self.each_page(|file, number| file.look(number, &options))?;
        if options.black {
            self.ink_to_gray(looks.iter().map(|look| look.is_stencil).collect())?;
        }
        if options.overprint {
            let pages = (1..).zip(&looks).filter(|(_, look)| look.is_over);
            self.mix_overprint(pages.map(|(number, _)| number).collect())?;
        }
        let below: BTreeSet<ObjectRef> =
            looks.iter().flat_map(|look| &look.below).copied().collect();
        let (mut plans, used): (Vec<Plan>, Vec<_>) = looks
            .into_iter()
            .map(|look| (look.plan, look.fonts))
            .unzip();
        let fonts = self.find_fonts(used)?;
        // The other library only reads files.
        let written = match self.changed {
            true => Some(self.written()?),
            false => None,
        };
        // All can be drawn without it too, only slower.
        let tops = match below.is_empty() {
            true => None,
            false => self.without(&below).ok(),
        };
        let tops = tops.filter(|tops| tops.pages().len() == plans.len());
        if let Some(written) = written {
            // The numbers of the objects change.
            self = Self::open(written)?;
            // The other plans have no numbers, and new colors do not change them.
            let old: Vec<bool> = plans.iter().map(|plan| plan.can_change).collect();
            if old.contains(&true) {
                let new = self.each_page(|file, number| {
                    let look = old[number as usize - 1].then(|| file.look(number, &options));
                    Ok(look.transpose()?.map(|look| look.plan))
                })?;
                for (plan, new) in plans.iter_mut().zip(new) {
                    if let Some(new) = new {
                        *plan = new;
                    }
                }
            }
        }
        let mut book: Vec<Option<f64>> = plans.iter().map(|plan| plan.dpi).collect();
        if is_cut && book.contains(&None) {
            // A page without images looks like the rest of the book, also if only it is drawn.
            book = Self::open_shared(whole)?
                .each_page(|file, number| Ok(file.look(number, &options)?.plan.dpi))?;
        }
        let mut book: Vec<f64> = book.into_iter().flatten().collect();
        book.sort_by(f64::total_cmp);
        let dpi = book.get(book.len() / 2).copied();
        let reader = Reader::new(Arc::new(self.data)).map_err(|_| PdfError::Render)?;
        if reader.pages().len() != plans.len() {
            return Err(PdfError::Render);
        }
        Ok(Renderer {
            reader,
            tops,
            places,
            plans,
            fonts,
            dpi,
            options,
        })
    }

    /// A file without these images. This one has to be opened again to have them.
    fn without(&mut self, images: &BTreeSet<ObjectRef>) -> Result<Reader, PdfError> {
        for &image in images {
            let image = self.pdf.get_object_handle(image);
            self.empty(&image)?;
        }
        Reader::new(Arc::new(self.written()?)).map_err(|_| PdfError::Render)
    }

    /// A file with only these pages, and without what else leads to the others.
    fn only(mut self, pages: &BTreeSet<u32>) -> Result<Self, PdfError> {
        let others = (1..).zip(self.pages.clone());
        let mut document = PageDocumentHelper::new(&mut self.pdf);
        for (_, page) in others.filter(|(number, _)| !pages.contains(number)) {
            document.remove_page(page).map_err(PdfError::PageTree)?;
        }
        // Bookmarks, links and the text for screen readers lead to every page. What is hidden is all
        // that changes how one looks.
        let root = self.pdf.root_handle().map_err(PdfError::Read)?;
        for key in root.try_get_keys().map_err(PdfError::Read)? {
            if !matches!(key.as_slice(), b"/Type" | b"/Pages" | b"/OCProperties") {
                root.remove_key(&key).map_err(PdfError::Read)?;
            }
        }
        let small = Self::open(self.written()?)?;
        if small.pages.len() != pages.len() {
            return Err(PdfError::Render);
        }
        Ok(small)
    }

    fn look(&mut self, number: u32, options: &Options) -> Result<Look, PdfError> {
        let visible = self.boxes(number)?;
        let (mut content, is_damaged) = match self.content(number) {
            Ok(content) => (content, false),
            Err(_) => (Content::default(), true),
        };
        if content.lines
            && let Some(cover) = only_cover(&content)
            && let Some(visible) = visible.visible()
            && let Some(reader) = self.reader()
            && let Some(page) = reader.page(number as usize - 1)
            && !has_marks(&page, cover, visible)
        {
            content.lines = false;
            content.fonts.clear();
        }
        // What is below a cover cannot be seen.
        let images = &content.images[content.cover.unwrap_or(0)..];
        let sharp = sharpest(images, options.coverage);
        let dots = sharp.and_then(|drawn| dpi(&drawn.image));
        let times = match dots {
            Some(dpi) if content.lines => {
                let [x0, y0, x1, y1] = visible.visible().unwrap_or_default();
                (text_dpi(x1 - x0, y1 - y0) / dpi).ceil().max(1.0)
            }
            _ => 1.0,
        };
        let is_scan = is_scan(&content);
        // Whether it is in color is only known when it is read.
        let is_small = options
            .limit(is_scan, true)
            .zip(dots)
            .is_none_or(|(most, dpi)| !is_above(dpi, most));
        let whole = (options.copy && visible.turned == 0)
            .then(|| copy(&content, visible.visible()?))
            .flatten();
        let is_over = content.inks.values().any(|&is_over| is_over);
        let below = match content.images.as_slice() {
            // Nothing is drawn for a page that is a scan.
            [only] if content.is_first_plain && times == 1.0 && !is_scan => {
                let is_gray = matches!(only.image.color.as_str(), "stencil" | "gray" | "gray icc");
                let is_usable = is_gray && !only.image.masked;
                ids(&content.images).filter(|_| is_usable)
            }
            // Publishers cut some scans in two, or along a line that is not quite straight.
            all if all.len() <= MOST_PARTS
                && is_stencil(&content)
                && !content.is_mixed
                && times == 1.0 =>
            {
                ids(all)
            }
            _ => None,
        }
        .unwrap_or_default();
        let plan = Plan {
            copy: whole.filter(|_| is_small),
            image: sharp.map(|drawn| (drawn.place, [drawn.image.width, drawn.image.height])),
            dpi: dots,
            is_scan,
            is_alone: is_scan && images.len() == 1,
            is_bilevel: sharp.is_some_and(|drawn| drawn.image.bits == Some(1)),
            is_ink: is_scan && sharp.is_some_and(|drawn| drawn.image.color == "cmyk"),
            is_below: !below.is_empty(),
            times,
            is_damaged,
            can_change: is_over || whole.is_some() || (is_scan && options.copy),
        };
        let fonts = content.fonts.iter();
        Ok(Look {
            is_stencil: is_stencil(&content),
            below,
            is_over,
            fonts: fonts.map(|font| font.object.object_ref()).collect(),
            plan,
        })
    }
}

impl Options {
    /// The most dots per inch for a page.
    fn limit(&self, is_scan: bool, is_gray: bool) -> Option<f64> {
        let most = self.most.filter(|_| self.shrink_scans || !is_scan);
        let in_color = self.most_in_color.filter(|_| !is_gray);
        most.into_iter().chain(in_color).reduce(f64::min)
    }
}

/// Whether a resolution is above a limit by more than what rounding does.
fn is_above(dpi: f64, most: f64) -> bool {
    dpi > most * 1.005
}

/// How many dots per inch text needs on a page with these sides.
fn text_dpi(width: f64, height: f64) -> f64 {
    let long = width.max(height);
    if long > LARGEST_PAGE {
        TEXT_DPI * USUAL_PAGE / long
    } else {
        TEXT_DPI
    }
}

fn dpi(image: &super::DrawnImage) -> Option<f64> {
    let [across, down] = image.dpi?;
    Some(f64::from(across.max(down))).filter(|&dpi| dpi >= 1.0)
}

/// The image that has the resolution for the page. That is the sharpest one, unless those as sharp
/// as it are only a small part of the page.
fn sharpest(images: &[Drawn], enough: f64) -> Option<&Drawn> {
    let mut images: Vec<&Drawn> = images
        .iter()
        .filter(|drawn| dpi(&drawn.image).is_some())
        .collect();
    images.sort_by_key(|drawn| Reverse(drawn.image.dpi));
    let mut covered = 0.0;
    images.into_iter().find(|drawn| {
        covered += drawn.image.share;
        covered >= enough
    })
}

/// The numbers of images, if all have one.
fn ids(images: &[Drawn]) -> Option<Vec<ObjectRef>> {
    let id = |drawn: &Drawn| drawn.object.as_ref().map(|(id, _)| *id);
    images.iter().map(id).collect()
}

/// The image that hides everything before it, if it can be told from the others.
fn only_cover(content: &Content) -> Option<ObjectIdentifier> {
    let id = |drawn: &Drawn| drawn.object.as_ref().map(|(id, _)| *id);
    let cover = id(&content.images[content.cover?])?;
    let copies = content
        .images
        .iter()
        .filter(|&drawn| id(drawn) == Some(cover));
    (copies.count() == 1).then(|| ObjectIdentifier::new(cover.number, cover.generation.into()))
}

/// Whether the page is an image with nothing on top.
fn is_scan(content: &Content) -> bool {
    !content.lines
        && content
            .cover
            .is_some_and(|last| last + 1 == content.images.len())
}

/// The last image if it is a JPEG as large as the page, and needs no change to be shown.
fn copy(content: &Content, page: super::Rect) -> Option<ObjectIdentifier> {
    let Drawn {
        image,
        object,
        place,
    } = content.images.last()?;
    let (id, object) = object.as_ref()?;
    let [a, b, c, d, ..] = *place;
    let is_upright = a > 0.0 && d > 0.0 && b == 0.0 && c == 0.0;
    let is_whole = around(*place)
        .iter()
        .zip(page)
        .all(|(side, edge)| (side - edge).abs() <= CLOSE);
    let about = object.try_get_stream_dict().ok()?;
    let get = |about: &ObjectHandle, key: &str| {
        about
            .try_get_key(key.as_bytes())
            .ok()
            .filter(|value| !value.is_null())
    };
    let filter = get(&about, "/Filter")?;
    let is_only_jpeg =
        image.format == "jpeg" && filter.as_array().is_none_or(|filters| filters.len() == 1);
    // Every other value turns the colors around, or changes them.
    let is_as_stored = get(&about, "/Decode").is_none_or(|range| {
        let range = range.as_array().unwrap_or_default();
        range
            .iter()
            .zip([0.0, 1.0].iter().cycle())
            .all(|(value, usual)| number(value) == Some(*usual))
    });
    let space = get(&about, "/ColorSpace");
    // Other color profiles would be lost, as the JPEG itself may not have them.
    let is_right_color = match image.color.as_str() {
        "" => space.is_none(),
        "gray" | "rgb" => space.is_none_or(|space| is_usual(&space)),
        "rgb icc" => space.is_some_and(|space| {
            let profile = space.as_array().and_then(|parts| parts.get(1).cloned());
            let data =
                profile.and_then(|profile| profile.get_stream_data(DecodeLevel::Generalized).ok());
            data.is_some_and(|data| is_srgb(&data))
        }),
        _ => false,
    };
    // Its red, green and blue are not stored as brightness and color, and only the PDF says so.
    let is_told = get(&about, "/DecodeParms").is_some_and(|how| {
        let how = how
            .as_array()
            .and_then(|all| all.first().cloned())
            .unwrap_or(how);
        get(&how, "/ColorTransform").and_then(|value| value.as_integer()) == Some(0)
    });
    (is_upright
        && is_whole
        && is_only_jpeg
        && is_as_stored
        && is_right_color
        && (image.color == "gray" || !is_told))
        .then(|| ObjectIdentifier::new(id.number, id.generation.into()))
}

/// Whether a color space of gray or RGB is shown as others show one without a profile. A calibrated one
/// often says the same as sRGB, but can say anything.
fn is_usual(space: &ObjectHandle) -> bool {
    /// The red of sRGB, and what most files round its gamma to.
    const RED: f64 = 0.4124;
    const GAMMA: f64 = 2.2;
    let parts = space.as_array().unwrap_or_default();
    let family = parts.first().and_then(ObjectHandle::as_name);
    if !family.is_some_and(|name| name.starts_with(b"Cal")) {
        return true;
    }
    let get = |key: &str| parts.get(1)?.try_get_key(key.as_bytes()).ok();
    let is_close = |value: Option<f64>, usual: f64| {
        value.is_some_and(|value| (value / usual - 1.0).abs() < 0.05)
    };
    let gammas = get("/Gamma").map_or_else(Vec::new, |gamma| {
        gamma.as_array().unwrap_or_else(|| vec![gamma])
    });
    let matrix = get("/Matrix").and_then(|matrix| matrix.as_array());
    !gammas.is_empty()
        && gammas.iter().all(|gamma| is_close(number(gamma), GAMMA))
        && (gammas.len() == 1 || is_close(matrix.and_then(|matrix| number(matrix.first()?)), RED))
}

impl Renderer {
    /// One of the pages that this was made for.
    pub fn page(&self, number: u32) -> Result<RenderedPage, RenderError> {
        let place = self.places[&number];
        let plan = &self.plans[place];
        let stored = plan.copy.and_then(|id| {
            let data = self.reader.xref().get::<Stream<'_>>(id)?.raw_data();
            // Those with four channels are ink.
            let jpeg = jpeg::read(data).filter(|jpeg| matches!(jpeg.channels, 1 | 3))?;
            Some((id, jpeg))
        });
        let mut drawn = None;
        if let Some((id, jpeg)) = stored {
            let mut is_page = plan.is_scan;
            if !is_page {
                // What is on it can be hidden, or not on the page.
                let first = self.draw(place, plan, 1.0)?;
                is_page = !first.is_incomplete && first.is_only(id, &self.page_at(place));
                drawn = (plan.times == 1.0).then_some(first);
            }
            if is_page && let Some(copy) = self.copy(jpeg, plan)? {
                return Ok(copy);
            }
        }
        let drawn = match drawn {
            Some(drawn) => drawn,
            None => self.draw(place, plan, plan.times)?,
        };
        self.save(place, plan, drawn)
    }

    /// The page that is only this JPEG. None if it is in color and too large for that.
    fn copy(&self, jpeg: Jpeg<'_>, plan: &Plan) -> Result<Option<RenderedPage>, RenderError> {
        let Jpeg {
            data,
            size,
            channels,
            is_cut,
        } = jpeg;
        let dpi = plan.dpi.unwrap_or(TEXT_DPI);
        let mut data = data.into_owned();
        let mut is_gray = channels == 1;
        if !is_gray && !is_cut {
            // One that cannot be read here can still be shown by others.
            if let Ok(image) = open_bytes(data.clone())
                && let Ok((colors, _)) = rgb8(&image)
                && (are_faint(&colors) || self.is_gray_to_model(&image, dpi)?)
                && let Ok(gray) = jpeg_to_gray(&data, self.options.optimize)
            {
                data = gray;
                is_gray = true;
            }
        }
        let most = self.options.limit(plan.is_scan, is_gray);
        if most.is_some_and(|most| is_above(dpi, most)) {
            return Ok(None);
        }
        Ok(Some(RenderedPage {
            data,
            is_copy: true,
            size,
            dpi,
            is_gray,
            is_incomplete: is_cut,
            replaced: Vec::new(),
        }))
    }

    /// Whether the model says that a page in color only shows gray. Without one, it does not.
    fn is_gray_to_model(&self, image: &Image, dpi: f64) -> Result<bool, ImageError> {
        let Some(model) = &self.options.model else {
            return Ok(false);
        };
        let small = smaller(image, dpi, MODEL_DPI, false)?;
        let image = small.as_ref().map_or(image, |(small, _)| small);
        Ok(!detect(image, Some(model))?.0)
    }

    fn page_at(&self, place: usize) -> Page<'_> {
        let page = self.reader.page(place);
        page.expect("there are as many pages as plans")
    }

    /// The pixels of a page, with `times` as many as its image has.
    fn draw(&self, place: usize, plan: &Plan, times: f64) -> Result<Bitmap, RenderError> {
        let page = &self.page_at(place);
        let to_page = page.initial_transform(true).to_kurbo();
        let (width, height) = page.render_dimensions();
        let (width, height) = (f64::from(width), f64::from(height));
        if !(width > 0.0 && height > 0.0) {
            return Err(RenderError::NoSize);
        }

        let grid = plan
            .image
            .and_then(|(place, pixels)| Grid::of(to_page * Affine::new(place), pixels, times));
        let mut grid = grid.unwrap_or_else(|| {
            let image = plan.image.and_then(|(place, [across, down])| {
                let [a, b, c, d, ..] = place;
                let dots = (f64::from(across) / a.hypot(b)).max(f64::from(down) / c.hypot(d));
                dots.is_finite().then_some(dots * times)
            });
            let dots = image.unwrap_or_else(|| {
                let least = DEFAULT_DPI / TEXT_DPI * text_dpi(width, height);
                let dpi = self.dpi.map_or(least, |dpi| dpi.max(least));
                dpi.min(self.options.most.unwrap_or(f64::MAX)) / 72.0
            });
            Grid {
                scale: [dots; 2],
                start: [0.0; 2],
            }
        });
        let is_too_large = |grid: &Grid| {
            let [across, down] = [grid.side(0, width).1, grid.side(1, height).1];
            f64::from(across) * f64::from(down) > MOST_PIXELS || across.max(down) > u16::MAX.into()
        };
        // Drawing it on the pixels of its images and making that smaller looks better, but this is
        // better than nothing.
        if is_too_large(&grid)
            && let Some(most) = self.options.limit(plan.is_scan, true)
        {
            grid.limit(most);
        }
        let (x, across) = grid.side(0, width);
        let (y, down) = grid.side(1, height);
        let (Ok(across), Ok(down), false) = (
            u16::try_from(across),
            u16::try_from(down),
            is_too_large(&grid),
        ) else {
            return Err(RenderError::TooLarge(across, down));
        };

        let is_incomplete = Arc::new(AtomicBool::new(false));
        let missing = Arc::clone(&is_incomplete);
        let settings = InterpreterSettings {
            // Notes and links are not a part of the page.
            render_content: RenderContent::PAGE,
            font_resolver: self.fonts.resolver(),
            warning_sink: Arc::new(move |warning| {
                if matches!(
                    warning,
                    InterpreterWarning::UnsupportedFont | InterpreterWarning::ImageDecodeFailure
                ) {
                    missing.store(true, Ordering::Relaxed);
                }
            }),
            ..InterpreterSettings::default()
        };
        let [scale_x, scale_y] = grid.scale;
        let transform =
            Affine::translate((x, y)) * Affine::scale_non_uniform(scale_x, scale_y) * to_page;
        let size = [across, down];
        let stored = plan
            .image
            .filter(|_| plan.is_alone)
            .and_then(|(place, pixels)| {
                let place = transform * Affine::new(place);
                stored(page, &settings, place, pixels, size)
            });
        let scan = match &self.tops {
            Some(tops) if stored.is_none() && plan.is_below => {
                only_scan(page, &settings, transform, size, plan.is_bilevel).zip(tops.page(place))
            }
            _ => None,
        };
        let (bytes, is_gray) = stored.unwrap_or_else(|| {
            let (scan, top) = scan.unzip();
            let page = top.as_ref().unwrap_or(page);
            let how = RenderSettings {
                force_image_interpolation: true,
                ..RenderSettings::default()
            };
            let mut context = RenderContext::new(across, down);
            render_into(
                page,
                &RenderCache::new(),
                &settings,
                &how,
                &mut context,
                transform,
            );
            context.flush();
            rasterize(&context, scan)
        });
        Ok(Bitmap {
            bytes,
            is_gray,
            size: (across.into(), down.into()),
            dpi: grid.dpi(),
            is_incomplete: is_incomplete.load(Ordering::Relaxed),
        })
    }

    fn save(&self, place: usize, plan: &Plan, drawn: Bitmap) -> Result<RenderedPage, RenderError> {
        let Bitmap {
            mut bytes,
            mut is_gray,
            size,
            mut dpi,
            is_incomplete,
        } = drawn;
        let is_ink = !is_gray && plan.is_ink && self.options.black;
        if let Some(gray) = is_ink.then(|| ink::black(&bytes)).flatten() {
            bytes = gray;
            is_gray = true;
        }
        let is_faint = !is_gray && are_faint(&bytes);
        // Some scans in black and white are stored in gray.
        let is_line_art = is_gray && is_two_tone(&bytes);
        let is_flat = is_flat(&bytes, is_gray);
        let mut lines = None;
        let mut has_few = false;
        let mut image = from_pixels(bytes, size)?;
        if is_faint || (!is_gray && self.is_gray_to_model(&image, dpi)?) {
            image = to_gray(&image)?;
            is_gray = true;
        }
        // Drawn on the pixels of its images first, a page also gets smaller without soft edges.
        if let Some(most) = self.options.limit(plan.is_scan, is_gray)
            && let Some(small) = smaller(&image, dpi, most, plan.is_bilevel || is_line_art)?
        {
            lines = is_line_art.then(|| match blocks(dpi, most) {
                Some(_) => Lines::Blocks,
                None => Lines::Mixed,
            });
            (image, dpi) = small;
        }
        if is_gray {
            (image, has_few) = self.options.shades.of(image, lines)?;
        }
        // It is compressed again, here or later, so a small file would only take longer.
        let mut data = if has_few {
            encode_png_fast_packed(&image)?
        } else {
            encode_png_fast(&image)?
        };
        let size = image.size();
        // The optimizer has its own copies of the pixels.
        drop(image);
        if self.options.optimize {
            let colors = match self.options.shades {
                // More than 16 of them are not packed yet. They can still be smooth, and up to a quarter
                // larger with one filter.
                Shades::Usual | Shades::Bits(..=4) if has_few => Colors::Packed,
                _ if is_gray && !has_few => Colors::Gray,
                _ => Colors::Any,
            };
            data = optimize_page(data, PNG_LEVEL, colors, is_flat)?;
        }
        Ok(RenderedPage {
            data,
            is_copy: false,
            size,
            dpi,
            is_gray,
            is_incomplete: plan.is_damaged || is_incomplete,
            replaced: self.fonts.replaced[place].clone(),
        })
    }
}

/// The pixels of a page that was drawn.
struct Bitmap {
    /// One for each pixel if it is gray, or else red, green and blue.
    bytes: Vec<u8>,
    is_gray: bool,
    size: (u32, u32),
    dpi: f64,
    is_incomplete: bool,
}

impl Bitmap {
    /// Whether these are exactly the pixels of an image of the page.
    fn is_only(&self, image: ObjectIdentifier, page: &Page<'_>) -> bool {
        let settings = InterpreterSettings::default();
        match only_image(page, Some(image), &settings) {
            Some(ImageData::Luma(gray)) => {
                self.is_gray && (gray.width, gray.height) == self.size && gray.data == self.bytes
            }
            Some(ImageData::Rgb(rgb)) if (rgb.width, rgb.height) == self.size => {
                let (colors, _) = rgb.data.as_chunks::<3>();
                if self.is_gray {
                    let mut both = colors.iter().zip(&self.bytes);
                    both.all(|(color, &gray)| *color == [gray; 3])
                } else {
                    rgb.data == self.bytes
                }
            }
            _ => false,
        }
    }
}

/// The pixels of the only image of a page, without drawing it, and whether they are gray. None if
/// the page needs more than cutting off its sides.
fn stored<'a>(
    page: &'a Page<'a>,
    settings: &InterpreterSettings,
    place: Affine,
    pixels: [u32; 2],
    [across, down]: [u16; 2],
) -> Option<(Vec<u8>, bool)> {
    /// Of a pixel. Which one is drawn is decided in its middle, so it could be a bit more.
    const CLOSE: f64 = 0.05;
    let [a, b, c, d, ..] = place.as_coeffs();
    // An image starts at its top, which is at 1 of the square that `place` moves.
    let is_upright = a > 0.0 && d < 0.0 && b.abs() < CLOSE && c.abs() < CLOSE;
    let sides = around(place.as_coeffs());
    let is_on_pixels = sides.iter().all(|side| (side - side.round()).abs() < CLOSE);
    let [x0, y0, x1, y1] = sides.map(|side| side.round() as i64);
    let is_as_large = [x1 - x0, y1 - y0] == pixels.map(i64::from);
    if !(is_upright && is_on_pixels && is_as_large) {
        return None;
    }
    if x0 > 0 || y0 > 0 || x1 < i64::from(across) || y1 < i64::from(down) {
        return None;
    }
    let (data, size, channels) = match only_image(page, None, settings)? {
        ImageData::Luma(gray) => (gray.data, [gray.width, gray.height], 1),
        ImageData::Rgb(rgb) => (rgb.data, [rgb.width, rgb.height], 3),
    };
    if size != pixels {
        return None;
    }
    let (left, top) = (-x0 as usize, -y0 as usize);
    let (across, down) = (usize::from(across), usize::from(down));
    let width = size[0] as usize;
    let data = if [width, size[1] as usize] == [across, down] {
        data
    } else {
        let rows = data.chunks_exact(width * channels).skip(top).take(down);
        let cut = rows.flat_map(|row| &row[left * channels..][..across * channels]);
        cut.copied().collect()
    };
    if channels == 1 {
        return Some((data, true));
    }
    let (colors, _) = data.as_chunks::<3>();
    if are_gray(colors) {
        return Some((colors.iter().map(|color| color[0]).collect(), true));
    }
    Some((data, false))
}

/// The stored pixels of an image of a page. If it is not said which one, that is the last, and none if
/// parts of it can be seen through.
pub(super) fn only_image<'a>(
    page: &'a Page<'a>,
    only: Option<ObjectIdentifier>,
    settings: &InterpreterSettings,
) -> Option<ImageData> {
    let mut found = Stored { only, image: None };
    let (across, down) = page.render_dimensions();
    let visible = Rect::new(0.0, 0.0, f64::from(across), f64::from(down));
    let cache = InterpreterCache::new();
    let place = page.initial_transform(true).to_kurbo();
    let mut context = Context::new(place, visible, &cache, page.xref(), settings.clone());
    interpret_page(page, &mut context, &mut found);
    found.image
}

/// Whether red, green and blue are the same everywhere. Looking at all of a row at once is much faster
/// than stopping at the first color.
fn are_gray<const CHANNELS: usize>(colors: &[[u8; CHANNELS]]) -> bool {
    colors.chunks(4096).all(|colors| {
        let apart = |color: &[u8; CHANNELS]| (color[0] ^ color[1]) | (color[1] ^ color[2]);
        colors.iter().fold(0, |any, color| any | apart(color)) == 0
    })
}

/// Whether five colors are nearly all of a page, such as one with text or a scan in black and white.
fn is_flat(bytes: &[u8], is_gray: bool) -> bool {
    // Some pixels are enough, and a prime number of them does not line up with screentones.
    const STEP: usize = 101;
    let mut counts = if is_gray {
        let mut counts = vec![0; 256];
        for &gray in bytes.iter().step_by(STEP) {
            counts[usize::from(gray)] += 1;
        }
        counts
    } else {
        let mut counts: HashMap<[u8; 3], usize> = HashMap::new();
        for &color in bytes.as_chunks().0.iter().step_by(STEP) {
            *counts.entry(color).or_default() += 1;
        }
        counts.into_values().collect()
    };
    let total: usize = counts.iter().sum();
    counts.sort_unstable_by_key(|&count| Reverse(count));
    counts.iter().take(5).sum::<usize>() * 10 >= total * 9
}

/// Whether pixels of red, green and blue have so little color that it is only noise.
fn are_faint(bytes: &[u8]) -> bool {
    let (colors, _) = bytes.as_chunks::<3>();
    colors.chunks(4096).all(|colors| {
        let apart = |&[r, g, b]: &[u8; 3]| r.max(g).max(b) - r.min(g).min(b);
        colors.iter().fold(0, |most, color| apart(color).max(most)) <= FAINT
    })
}

/// Takes the image of a page instead of drawing it.
struct Stored {
    only: Option<ObjectIdentifier>,
    image: Option<ImageData>,
}

impl Device<'_> for Stored {
    fn draw_image(&mut self, image: PdfImage<'_, '_>, _: ImageDrawProps<'_>) {
        let PdfImage::Raster(image) = image else {
            return;
        };
        let is_wanted = self.only.map(|id| image.stream().obj_id() == Some(id));
        if is_wanted != Some(false) {
            let take = |image, alpha: Option<_>| {
                self.image = (is_wanted.is_some() || alpha.is_none()).then_some(image);
            };
            image.with_rgba(take, None);
        }
    }

    fn draw_path(&mut self, _: &Path, _: DrawProps<'_>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(&mut self, _: TransparencyGroup<'_>) {}
    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, '_>, _: DrawProps<'_>, _: &DrawMode) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
}

/// The pixels of what was drawn, on white or a gray page, and whether they are gray.
fn rasterize(context: &RenderContext, below: Option<Vec<u8>>) -> (Vec<u8>, bool) {
    let (across, down) = (context.width(), context.height());
    let row = usize::from(across) * 4;
    let mut band = vec![0; row * usize::from(BAND.min(down))];
    let mut bytes = Vec::with_capacity(usize::from(across) * usize::from(down));
    let mut is_gray = true;
    for top in (0..down).step_by(usize::from(BAND)) {
        let rows = BAND.min(down - top);
        let band = &mut band[..row * usize::from(rows)];
        let mut target_init = TargetInit::Clear(WHITE);
        if let Some(below) = &below {
            let first = usize::from(top) * usize::from(across);
            let (colors, _) = band.as_chunks_mut::<4>();
            for (color, &gray) in colors.iter_mut().zip(&below[first..]) {
                *color = [gray, gray, gray, u8::MAX];
            }
            target_init = TargetInit::SrcOver;
        }
        let settings = RasterizerSettings {
            target_init,
            offset: (0, -i32::from(top)),
            ..RasterizerSettings::default()
        };
        if let Some(target) = PixmapMut::new(across, rows, band) {
            context.render_with(target, &mut Default::default(), settings);
        }
        let (colors, _) = band.as_chunks::<4>();
        if is_gray && !are_gray(colors) {
            is_gray = false;
            // Growing it takes up to twice as much memory as it needs.
            let mut colors = Vec::with_capacity(bytes.capacity() * 3);
            colors.extend(bytes.iter().flat_map(|&gray| [gray; 3]));
            bytes = colors;
        }
        if is_gray {
            bytes.extend(colors.iter().map(|color| color[0]));
        } else {
            bytes.extend(colors.iter().flat_map(|&[r, g, b, _]| [r, g, b]));
        }
    }
    (bytes, is_gray)
}

/// The page with at most so many dots per inch, and how many it has then. None if it has no more
/// than that already.
///
/// One with only black and white that can lose a whole number of times its size gets blocks of 2x2
/// or more pixels as one. Otherwise its screentones are cut at another place each time, and that
/// makes them uneven and the file much larger.
fn smaller(
    image: &Image,
    dpi: f64,
    most: f64,
    is_bilevel: bool,
) -> Result<Option<(Image, f64)>, ImageError> {
    if !is_above(dpi, most) {
        return Ok(None);
    }
    let (width, height) = image.size();
    if is_bilevel
        && let Some(block) = blocks(dpi, most)
        && width.min(height) >= block
    {
        let whole = chop(image, 0, 0, width % block, height % block)?;
        let size = ResizeTarget::Exact {
            width: width / block,
            height: height / block,
        };
        return Ok(Some((
            resize(&whole, size, "area")?,
            dpi / f64::from(block),
        )));
    }
    // Black and white are as sharp as they can be, so a soft kernel only adds shades around them.
    let kernel = if is_bilevel {
        "area"
    } else {
        "mitchell-netravalli"
    };
    let small = resize(image, ResizeTarget::Multiply(most / dpi), kernel)?;
    Ok(Some((small, most)))
}

/// How many pixels on each side become one, if that is a whole number.
fn blocks(dpi: f64, most: f64) -> Option<u32> {
    let times = (dpi / most).round();
    (!is_above(dpi / times, most) && dpi / times > most * 0.995).then_some(times as u32)
}

/// How a scan in black and white got smaller.
#[derive(Clone, Copy)]
enum Lines {
    /// Whole pixels became one.
    Blocks,
    /// Pixels also became a part of more than one.
    Mixed,
}

fn as_few(made: AutoPosterize) -> Option<Image> {
    match made {
        AutoPosterize::Lossless { image, .. } | AutoPosterize::Posterized { image, .. } => {
            Some(image)
        }
        AutoPosterize::Skipped(_) => None,
    }
}

impl Shades {
    /// The image, and whether it lost shades. Only a scan in black and white that got smaller loses them
    /// without being asked.
    fn of(self, image: Image, lines: Option<Lines>) -> Result<(Image, bool), ImageError> {
        let limits = BandingLimits::default();
        let few = match (self, lines) {
            // They have few shades but for what is painted on top. Other ones would not be as light.
            (Self::Usual, Some(Lines::Blocks)) => {
                as_few(auto_bits(&image, 4..=4, Method::Lloyd, limits)?)
            }
            (Self::Usual, Some(Lines::Mixed)) => {
                match by_light(&image, FEW_SHADES, Some(limits))? {
                    Some(few) => Some(few),
                    None => by_bits_checked(&image, 4, Method::Even, limits)?.0,
                }
            }
            (Self::All | Self::Usual, _) => None,
            // With so few, the closest ones would make it lighter.
            (Self::Bits(bits @ 2..=3), Some(Lines::Mixed)) => by_light(&image, 1 << bits, None)?,
            (Self::Bits(bits), _) => Some(by_bits(&image, bits, Method::Lloyd)?),
            (Self::Auto, _) => as_few(auto_bits(&image, FEW_BITS, Method::Lloyd, limits)?),
        };
        let is_changed = few.is_some();
        Ok((few.unwrap_or(image), is_changed))
    }
}

/// Where the pixels are on a page.
struct Grid {
    /// Pixels for each point.
    scale: [f64; 2],
    /// Where a pixel of the image starts, in pixels from the corner of the page.
    start: [f64; 2],
}

impl Grid {
    /// The pixels of an image that is drawn by `place`, `times` as many of them. None if it is not
    /// straight, or stretched.
    fn of(place: Affine, [across, down]: [u32; 2], times: f64) -> Option<Self> {
        let matrix = place.as_coeffs();
        let [a, b, c, d, ..] = matrix;
        let [x0, y0, x1, y1] = around(matrix);
        let nothing = 1e-6 * (x1 - x0).max(y1 - y0);
        let pixels = if b.abs() <= nothing && c.abs() <= nothing {
            [across, down]
        } else if a.abs() <= nothing && d.abs() <= nothing {
            [down, across]
        } else {
            return None;
        };
        let scale = [
            times * f64::from(pixels[0]) / (x1 - x0),
            times * f64::from(pixels[1]) / (y1 - y0),
        ];
        let is_square = (scale[0] / scale[1] - 1.0).abs() < 0.01;
        (is_square && scale[0].is_finite()).then(|| Self {
            scale,
            start: [x0 * scale[0], y0 * scale[1]],
        })
    }

    fn dpi(&self) -> f64 {
        self.scale[0].max(self.scale[1]) * 72.0
    }

    /// Makes the pixels larger if there are more than `most` of them for each inch. They are no
    /// longer those of an image then, so they start at the corner of the page.
    fn limit(&mut self, most: f64) {
        let times = (most / self.dpi()).min(1.0);
        self.scale = self.scale.map(|scale| scale * times);
        self.start = [0.0; 2];
    }

    /// How far to move a side of the page with `length` points, and how many pixels it has. Those
    /// that are only a part of the page are left out, as they would be mixed with white.
    fn side(&self, side: usize, length: f64) -> (f64, u32) {
        // The page is cut with a tolerance of 1/256.
        const CLOSE: f64 = 0.003;
        let moved = self.start[side].round() - self.start[side];
        let first = (moved - CLOSE).ceil();
        let last = (length * self.scale[side] + moved + CLOSE).floor();
        (moved - first, (last - first).max(1.0) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_flat_and_photos_are_not() {
        let text: Vec<u8> = (0..60_000)
            .map(|at| if at % 7 == 0 { (at % 256) as u8 } else { 255 })
            .collect();
        let photo: Vec<u8> = (0..60_000).map(|at| (at / 300) as u8).collect();
        assert!(is_flat(&[0; 3], true));
        for is_gray in [true, false] {
            assert!(!is_flat(&photo, is_gray));
        }
        assert!(!is_flat(&text, true));
        let text: Vec<u8> = text.iter().map(|&shade| shade.max(250)).collect();
        assert!(is_flat(&text, true));
        // Red paper with a bit of blue is flat too.
        let colors: Vec<u8> = (0..20_000)
            .flat_map(|at| {
                if at % 9 == 0 {
                    [0, 0, 200]
                } else {
                    [200, 0, 0]
                }
            })
            .collect();
        assert!(is_flat(&colors, false));
    }
}
