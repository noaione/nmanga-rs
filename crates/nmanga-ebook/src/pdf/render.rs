//! The pages of a PDF as images.
//!
//! A page that is only one stored JPEG gives that file. Others are drawn by `hayro`, on the pixels
//! of the images on the page. At any other size, or moved by a part of a pixel, an image would
//! have to be scaled, and that makes its edges soft.

use std::cmp::Reverse;
use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use flpdf::ObjectRef;
use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning, RenderContent};
use hayro::hayro_syntax::Pdf as Reader;
use hayro::hayro_syntax::object::{ObjectIdentifier, Stream};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::kurbo::Affine;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use nmanga_core::number::format_page_numbers;
use nmanga_image::codec::{Image, ImageError, chop, encode_png, from_pixels, to_gray};
use nmanga_image::color::{Model, detect};
use nmanga_image::optimize::{Kind, optimize, optimize_gray};
use nmanga_image::posterize::{Method, by_bits, similarity};
use nmanga_image::resize::{ResizeTarget, resize};

use super::black::is_stencil;
use super::fonts::Fonts;
pub use super::fonts::{ReplacedFont, Replacement};
use super::images::{Content, Drawn, Matrix, around};
use super::{PdfError, PdfFile};

/// For a page without images in a book that has none at all.
const DEFAULT_DPI: f64 = 600.0;
/// Text and lines are drawn with at least this, also on top of an image that has less.
const TEXT_DPI: f64 = 300.0;
/// The same that `optimize` uses, as more than that is slow for a little.
const PNG_LEVEL: u8 = 1;
/// 16 shades are what a PNG can hold in half of the space. More still make it smaller, up to 64.
const FEW_BITS: RangeInclusive<u8> = 4..=6;
/// The SSIMULACRA2 score from which nobody sees the difference without looking for it.
const SIMILAR: f64 = 80.0;
/// The model answers the same for a small page, and much faster.
const MODEL_DPI: f64 = 150.0;
/// More pixels than this need several GB for a single page.
const MOST_PIXELS: f64 = 250_000_000.0;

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
    /// Whether to make the PNG files as small as possible, which takes most of the time.
    pub optimize: bool,
}

/// How many shades a gray page has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shades {
    All,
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
    /// The JPEG that is the whole page.
    copy: Option<ObjectIdentifier>,
    /// An image to line up with: where it is, and its size in pixels.
    image: Option<(Matrix, [u32; 2])>,
    /// Of that image.
    dpi: Option<f64>,
    /// Whether the page is only that image.
    is_scan: bool,
    /// Whether that image is stored in gray.
    is_gray: bool,
    /// Whether that image has only black and white.
    is_bilevel: bool,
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
    is_stencil: bool,
    /// Whether a spot ink is on top of others.
    is_over: bool,
    /// None if one has no number.
    fonts: Option<Vec<ObjectRef>>,
}

/// Draws the pages of a PDF, also many at the same time.
pub struct Renderer {
    reader: Reader,
    plans: Vec<Plan>,
    fonts: Fonts,
    /// For pages without images.
    dpi: f64,
    options: Options,
}

impl PdfFile {
    /// Pages get the resolution of their images, up to what the options say.
    pub fn renderer(mut self, options: Options) -> Result<Renderer, PdfError> {
        let looks = self.each_page(|file, number| file.look(number, &options))?;
        if options.black {
            self.ink_to_gray(looks.iter().map(|look| look.is_stencil).collect())?;
        }
        if options.overprint {
            let pages = (1..).zip(&looks).filter(|(_, look)| look.is_over);
            self.mix_overprint(pages.map(|(number, _)| number).collect())?;
        }
        let (mut plans, used): (Vec<Plan>, Vec<_>) = looks
            .into_iter()
            .map(|look| (look.plan, look.fonts))
            .unzip();
        let fonts = self.find_fonts(used)?;
        if self.changed {
            // The other library only reads files, and the numbers of the objects change.
            self = Self::open(self.written()?)?;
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
        let mut book: Vec<f64> = plans.iter().filter_map(|plan| plan.dpi).collect();
        book.sort_by(f64::total_cmp);
        let dpi = book.get(book.len() / 2).copied().unwrap_or(DEFAULT_DPI);
        let reader = Reader::new(self.data.to_vec()).map_err(|_| PdfError::Render)?;
        if reader.pages().len() != plans.len() {
            return Err(PdfError::Render);
        }
        Ok(Renderer {
            reader,
            plans,
            fonts,
            dpi: dpi.max(TEXT_DPI),
            options,
        })
    }

    fn look(&mut self, number: u32, options: &Options) -> Result<Look, PdfError> {
        let visible = self.boxes(number)?;
        let (content, is_damaged) = match self.content(number) {
            Ok(content) => (content, false),
            Err(_) => (Content::default(), true),
        };
        let sharp = sharpest(&content.images, options.coverage);
        let dots = sharp.and_then(|drawn| dpi(&drawn.image));
        let times = match dots {
            Some(dpi) if content.lines => (TEXT_DPI / dpi).ceil().max(1.0),
            _ => 1.0,
        };
        let is_scan = is_scan(&content);
        let is_gray = sharp.is_some_and(|drawn| drawn.image.color.starts_with("gray"));
        let is_small = options
            .limit(is_scan, is_gray)
            .zip(dots)
            .is_none_or(|(most, dpi)| !is_above(dpi, most));
        let copy = (options.copy && visible.turned == 0 && is_scan && is_small)
            .then(|| copy(&content, visible.visible()?))
            .flatten();
        let is_over = content.inks.values().any(|&is_over| is_over);
        let plan = Plan {
            copy,
            image: sharp.map(|drawn| (drawn.place, [drawn.image.width, drawn.image.height])),
            dpi: dots,
            is_scan,
            is_gray,
            is_bilevel: sharp.is_some_and(|drawn| drawn.image.bits == Some(1)),
            times,
            is_damaged,
            can_change: is_over || (is_scan && options.copy),
        };
        let fonts = content.fonts.iter();
        Ok(Look {
            is_stencil: is_stencil(&content),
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

/// Whether the page is an image with nothing on top.
fn is_scan(content: &Content) -> bool {
    !content.lines
        && content
            .cover
            .is_some_and(|last| last + 1 == content.images.len())
}

/// The JPEG that is the page, for one that [is a scan](is_scan), if it needs no change to be shown.
fn copy(content: &Content, page: super::Rect) -> Option<ObjectIdentifier> {
    let Drawn {
        image,
        object,
        place,
    } = content.images.last()?;
    let (id, object) = object.as_ref()?;
    let [a, b, c, d, ..] = *place;
    let is_upright = a > 0.0 && d > 0.0 && b == 0.0 && c == 0.0;
    // Half a pixel, as more would have to be cut off.
    let is_whole = around(*place)
        .iter()
        .zip(page)
        .enumerate()
        .all(|(at, (side, edge))| {
            let pixel = match at % 2 {
                0 => a / f64::from(image.width),
                _ => d / f64::from(image.height),
            };
            (side - edge).abs() < pixel / 2.0
        });
    let about = object.try_get_stream_dict().ok()?;
    let get = |key: &str| {
        about
            .try_get_key(key.as_bytes())
            .ok()
            .filter(|value| !value.is_null())
    };
    let filter = get("/Filter")?;
    let is_only_jpeg = image.format == "jpeg"
        && filter.as_array().is_none_or(|filters| filters.len() == 1)
        && get("/Decode").is_none();
    // Other color profiles would be lost, as the JPEG itself may not have them.
    let is_right_color = match image.color.as_str() {
        "gray" | "rgb" => true,
        "rgb icc" => get("/ColorSpace").is_some_and(|space| is_srgb(&space)),
        _ => false,
    };
    (is_upright && is_whole && is_only_jpeg && is_right_color)
        .then(|| ObjectIdentifier::new(id.number, id.generation.into()))
}

/// Whether the profile of a color space says that it is sRGB.
fn is_srgb(space: &flpdf::ObjectHandle) -> bool {
    let profile = space.as_array().and_then(|parts| parts.get(1).cloned());
    let data = profile.and_then(|profile| {
        let data = profile.get_stream_data(flpdf::DecodeLevel::Generalized);
        data.ok()
    });
    data.is_some_and(|data| {
        // Newer profiles have two bytes for each letter.
        let text: Vec<u8> = data.iter().copied().filter(|&byte| byte != 0).collect();
        text.windows(4).any(|word| word == b"sRGB")
    })
}

impl Renderer {
    /// A page, which counts from 1 and has to exist.
    pub fn page(&self, number: u32) -> Result<RenderedPage, RenderError> {
        let plan = &self.plans[number as usize - 1];
        if let Some(id) = plan.copy
            && let Some(stream) = self.reader.xref().get::<Stream<'_>>(id)
        {
            let data = stream.raw_data();
            if data.starts_with(&[0xFF, 0xD8]) {
                return Ok(RenderedPage {
                    data: data.into_owned(),
                    is_copy: true,
                    size: plan
                        .image
                        .map_or((0, 0), |(_, [width, height])| (width, height)),
                    dpi: plan.dpi.unwrap_or(self.dpi),
                    is_gray: plan.is_gray,
                    is_incomplete: false,
                    replaced: Vec::new(),
                });
            }
        }
        self.draw(number, plan)
    }

    fn draw(&self, number: u32, plan: &Plan) -> Result<RenderedPage, RenderError> {
        let page = &self.reader.pages()[number as usize - 1];
        let to_page = page.initial_transform(true).to_kurbo();
        let (width, height) = page.render_dimensions();
        let (width, height) = (f64::from(width), f64::from(height));
        if !(width > 0.0 && height > 0.0) {
            return Err(RenderError::NoSize);
        }

        let grid = plan
            .image
            .and_then(|(place, pixels)| Grid::of(to_page * Affine::new(place), pixels, plan.times));
        let grid = grid.unwrap_or_else(|| {
            let image = plan.image.and_then(|(place, [across, down])| {
                let [a, b, c, d, ..] = place;
                let dots = (f64::from(across) / a.hypot(b)).max(f64::from(down) / c.hypot(d));
                dots.is_finite().then_some(dots * plan.times)
            });
            let dots = image.unwrap_or(self.dpi.min(self.options.most.unwrap_or(f64::MAX)) / 72.0);
            Grid {
                scale: [dots; 2],
                start: [0.0; 2],
            }
        });
        let (x, across) = grid.side(0, width);
        let (y, down) = grid.side(1, height);
        let is_too_large = f64::from(across) * f64::from(down) > MOST_PIXELS;
        let (Ok(across), Ok(down), false) =
            (u16::try_from(across), u16::try_from(down), is_too_large)
        else {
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
        // An image that is on the pixels stays the same. Others that need to grow get no stairs.
        let how = RenderSettings {
            force_image_interpolation: true,
            ..RenderSettings::default()
        };
        let mut context = RenderContext::new(across, down);
        let [scale_x, scale_y] = grid.scale;
        let transform =
            Affine::translate((x, y)) * Affine::scale_non_uniform(scale_x, scale_y) * to_page;
        render_into(
            page,
            &RenderCache::new(),
            &settings,
            &how,
            &mut context,
            transform,
        );
        context.flush();
        let mut pixels = Pixmap::new(across, down);
        let white = RasterizerSettings {
            target_init: TargetInit::Clear(WHITE),
            ..RasterizerSettings::default()
        };
        context.render_with(&mut pixels, &mut Default::default(), white);
        // It holds the images of the page, and making the page smaller needs much memory too.
        drop(context);

        let (colors, _) = pixels.data_as_u8_slice().as_chunks::<4>();
        let mut is_gray = colors.iter().all(|[r, g, b, _]| r == g && g == b);
        let bytes = if is_gray {
            colors.iter().map(|color| color[0]).collect()
        } else {
            colors.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect()
        };
        drop(pixels);
        let mut image = from_pixels(bytes, (across.into(), down.into()))?;
        let mut dpi = scale_x.max(scale_y) * 72.0;
        if let Some(model) = self.options.model.as_ref().filter(|_| !is_gray) {
            let small = smaller(&image, dpi, MODEL_DPI, false)?;
            if !detect(
                small.as_ref().map_or(&image, |(small, _)| small),
                Some(model),
            )?
            .0
            {
                image = to_gray(&image)?;
                is_gray = true;
            }
        }
        // Drawn on the pixels of its images first, a page also gets smaller without soft edges.
        if let Some(most) = self.options.limit(plan.is_scan, is_gray)
            && let Some(small) = smaller(&image, dpi, most, plan.is_bilevel)?
        {
            (image, dpi) = small;
        }
        if is_gray {
            image = self.options.shades.of(image)?;
        }
        let mut data = encode_png(&image)?;
        if self.options.optimize {
            data = match self.options.shades {
                Shades::All if is_gray => optimize_gray(data, PNG_LEVEL)?,
                // Shades that are not evenly spaced only fit in a few bits with a palette.
                _ => optimize(data, Kind::Png, false, PNG_LEVEL)?,
            };
        }
        Ok(RenderedPage {
            data,
            is_copy: false,
            size: image.size(),
            dpi,
            is_gray,
            is_incomplete: plan.is_damaged || is_incomplete.load(Ordering::Relaxed),
            replaced: self.fonts.replaced[number as usize - 1].clone(),
        })
    }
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
    let times = (dpi / most).round();
    let (width, height) = image.size();
    let block = times as u32;
    if is_bilevel
        && !is_above(dpi / times, most)
        && dpi / times > most * 0.995
        && width.min(height) >= block
    {
        let whole = chop(image, 0, 0, width % block, height % block)?;
        let size = ResizeTarget::Exact {
            width: width / block,
            height: height / block,
        };
        return Ok(Some((resize(&whole, size, "area")?, dpi / times)));
    }
    let small = resize(
        image,
        ResizeTarget::Multiply(most / dpi),
        "mitchell-netravalli",
    )?;
    Ok(Some((small, most)))
}

impl Shades {
    fn of(self, image: Image) -> Result<Image, ImageError> {
        match self {
            Self::All => Ok(image),
            Self::Bits(bits) => by_bits(&image, bits, Method::Lloyd),
            Self::Auto => {
                // The score needs 8x8 pixels.
                if image.width().min(image.height()) >= 8 {
                    for bits in FEW_BITS {
                        let fewer = by_bits(&image, bits, Method::Lloyd)?;
                        if similarity(&image, &fewer)? >= SIMILAR {
                            return Ok(fewer);
                        }
                    }
                }
                Ok(image)
            }
        }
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
