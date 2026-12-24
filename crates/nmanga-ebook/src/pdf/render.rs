//! The pages of a PDF as images.
//!
//! A page that is only one stored JPEG gives that file. Others are drawn by `hayro`, on the pixels
//! of the images on the page. At any other size, or moved by a part of a pixel, an image would
//! have to be scaled, and that makes its edges soft.

use std::cmp::Reverse;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hayro::hayro_interpret::util::TransformExt;
use hayro::hayro_interpret::{InterpreterSettings, InterpreterWarning, RenderContent};
use hayro::hayro_syntax::Pdf as Reader;
use hayro::hayro_syntax::object::{ObjectIdentifier, Stream};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::kurbo::Affine;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, TargetInit};
use hayro::{RenderCache, RenderSettings, render_into};
use nmanga_image::codec::{ImageError, encode_png, from_pixels};
use nmanga_image::resize::{ResizeTarget, resize};

use super::fonts::Fonts;
pub use super::fonts::{ReplacedFont, Replacement};
use super::images::{Content, Drawn, Matrix, around};
use super::{PdfError, PdfFile};

/// For a page without images in a book that has none at all.
const DEFAULT_DPI: f64 = 600.0;
/// Text and lines are drawn with at least this, also on top of an image that has less.
const TEXT_DPI: f64 = 300.0;
/// How much of a page the sharpest images have to cover to count, so that a logo does not.
const ENOUGH: f64 = 0.15;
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

pub struct RenderedPage {
    /// A PNG, or the stored JPEG that is the whole page.
    pub data: Vec<u8>,
    pub is_jpeg: bool,
    pub size: (u32, u32),
    /// Whether a font or an image could not be read, so something is missing.
    pub is_incomplete: bool,
    /// Fonts that are neither in the PDF nor installed.
    pub replaced: Vec<ReplacedFont>,
}

/// How to draw a page.
struct Plan {
    /// The JPEG that is the whole page.
    copy: Option<ObjectIdentifier>,
    /// An image to line up with: where it is, and its size in pixels.
    image: Option<(Matrix, [u32; 2])>,
    /// How many dots become one of the image, for text on an image with few of them.
    times: f64,
    /// Whether its content could only be read in part.
    is_damaged: bool,
}

/// Draws the pages of a PDF, also many at the same time.
pub struct Renderer {
    reader: Reader,
    plans: Vec<Plan>,
    fonts: Fonts,
    /// For pages without images.
    dpi: f64,
    /// The most that a page can have.
    most: Option<f64>,
}

impl PdfFile {
    /// Pages get the resolution of their images, but not more than `most` dots per inch. With
    /// `black`, black ink becomes real black, see [`fix_black`](Self::fix_black).
    pub fn renderer(mut self, most: Option<f64>, black: bool) -> Result<Renderer, PdfError> {
        if black {
            self.ink_to_gray()?;
        }
        let fonts = self.find_fonts()?;
        if self.changed {
            // The other library only reads files, and the numbers of the objects change.
            self = Self::open(self.written()?)?;
        }
        let mut plans = Vec::new();
        let mut book: Vec<f64> = Vec::new();
        for number in 1..=self.page_count() {
            let visible = self.boxes(number)?;
            let (content, is_damaged) = match self.content(number) {
                Ok(content) => (content, false),
                Err(_) => (Content::default(), true),
            };
            let sharp = sharpest(&content.images);
            let times = match sharp.and_then(|drawn| dpi(&drawn.image)) {
                Some(dpi) => {
                    book.push(dpi);
                    match content.lines {
                        true => (TEXT_DPI / dpi).ceil().max(1.0),
                        false => 1.0,
                    }
                }
                None => 1.0,
            };
            let is_upright = visible.turned == 0;
            let fits = |dpi| most.is_none_or(|most| dpi <= most * 1.005);
            let is_sharp_enough = sharp.and_then(|drawn| dpi(&drawn.image)).is_none_or(fits);
            let copy = (is_upright && is_sharp_enough)
                .then(|| copy(&content, visible.visible()?))
                .flatten();
            plans.push(Plan {
                copy,
                image: sharp.map(|drawn| (drawn.place, [drawn.image.width, drawn.image.height])),
                times,
                is_damaged,
            });
        }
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
            most,
        })
    }
}

fn dpi(image: &super::DrawnImage) -> Option<f64> {
    let [across, down] = image.dpi?;
    Some(f64::from(across.max(down))).filter(|&dpi| dpi >= 1.0)
}

/// The image that has the resolution for the page. That is the sharpest one, unless those as sharp
/// as it are only a small part of the page.
fn sharpest(images: &[Drawn]) -> Option<&Drawn> {
    let mut images: Vec<&Drawn> = images
        .iter()
        .filter(|drawn| dpi(&drawn.image).is_some())
        .collect();
    images.sort_by_key(|drawn| Reverse(drawn.image.dpi));
    let mut covered = 0.0;
    images.into_iter().find(|drawn| {
        covered += drawn.image.share;
        covered >= ENOUGH
    })
}

/// The JPEG that is the page, if nothing is on top of it and it needs no change to be shown.
fn copy(content: &Content, page: super::Rect) -> Option<ObjectIdentifier> {
    let last = content.cover?;
    if content.lines || last + 1 != content.images.len() {
        return None;
    }
    let Drawn {
        image,
        object,
        place,
    } = &content.images[last];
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
                    is_jpeg: true,
                    size: plan
                        .image
                        .map_or((0, 0), |(_, [width, height])| (width, height)),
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
            let dots = image.unwrap_or(self.dpi.min(self.most.unwrap_or(f64::MAX)) / 72.0);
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

        let (colors, _) = pixels.data_as_u8_slice().as_chunks::<4>();
        let is_gray = colors.iter().all(|[r, g, b, _]| r == g && g == b);
        let bytes = if is_gray {
            colors.iter().map(|color| color[0]).collect()
        } else {
            colors.iter().flat_map(|&[r, g, b, _]| [r, g, b]).collect()
        };
        drop(pixels);
        let mut image = from_pixels(bytes, (across.into(), down.into()))?;
        let dpi = scale_x.max(scale_y) * 72.0;
        // Drawn on the pixels of its images first, a page also gets smaller without soft edges.
        if let Some(most) = self.most.filter(|most| most * 1.005 < dpi) {
            let factor = ResizeTarget::Multiply(most / dpi);
            image = resize(&image, factor, "mitchell-netravalli")?;
        }
        Ok(RenderedPage {
            data: encode_png(&image)?,
            is_jpeg: false,
            size: image.size(),
            is_incomplete: plan.is_damaged || is_incomplete.load(Ordering::Relaxed),
            replaced: self.fonts.replaced[number as usize - 1].clone(),
        })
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
