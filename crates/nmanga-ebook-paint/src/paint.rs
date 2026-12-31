//! Puts boxes on top of each other in the order of CSS 2.1, appendix E, and draws them.

use std::borrow::Cow;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::filter_effects::{EdgeMode, Filter, FilterPrimitive};
use vello_cpu::kurbo::{
    self, Affine, BezPath, Cap, CubicBez, Ellipse, ParamCurve, PathEl, Point, Rect as Area, Shape,
    Stroke, StrokeOpts, Vec2,
};
use vello_cpu::peniko::{
    BlendMode as PenikoBlend, ColorStop, Compose, Extend, Fill, Gradient, ImageAlphaType,
    ImageQuality, ImageSampler, Mix,
};
use vello_cpu::{Image as Brush, ImageSource, PixelMetadata, Pixmap, RenderContext, Resources};

use crate::layout::{Fragment, Picture, Piece, Rect, Text};
use crate::pixels::{self, Drawn as Made, Images, Loaded, Pixels};
use crate::style::{
    BasicShape, BgBox, BgImage, BgSize, BlendMode, BorderStyle, ClipPath, Color, FilterOp,
    GradientKind, ImageSide, Length, LineStyle, ListStyle, Repeat, Style, Visibility, WritingMode,
    fitting, px,
};
use crate::svg::Svg;
use crate::{PaintError, Word};

/// The longest side of a page, as in `epub render`.
pub const MAX_SIDE: u32 = 16_384;

/// How often the image behind an element can be there.
const MAX_TILES: f64 = 65_536.0;

/// Letters sit this close to the edge of an image that is all of the page, in CSS pixels.
const NEARLY: f64 = 1.0;

#[derive(Clone)]
enum Clip {
    Rect(Area),
    Path(BezPath, Fill),
}

type Clips = Rc<Vec<(Affine, Clip)>>;

struct Op<'a> {
    place: Affine,
    clips: Clips,
    what: What<'a>,
}

/// Images of style sheets, by the one that names them and the link in it: the index in `images`, the size that
/// it has in CSS pixels, and the aspect ratio of an SVG with no more than that.
pub type BgMap = HashMap<(String, String), (usize, (f64, f64), Option<f64>)>;

enum What<'a> {
    Fill(Area, [u8; 4]),
    Shape(BezPath, [u8; 4]),
    /// The colors in the box, inside of the shape. It can be there again and again along its sides, each as
    /// far from the one before, with an optional extra transform (for elliptical radial gradients).
    Tiles(BezPath, Area, [Option<f64>; 2], Gradient, Affine),
    /// A raster image tiled inside of the shape, or only the part of it between these shares of its sides.
    BgPicture(BezPath, Area, [Option<f64>; 2], usize, Option<Area>),
    /// A rounded box shadow (`blur` is the CSS blur radius, `inset` clips inside the box).
    BoxShadow {
        outer: Area,
        outer_round: [(f64, f64); 4],
        inner: Area,
        inner_round: [(f64, f64); 4],
        blur: f64,
        color: [u8; 4],
        inset: bool,
    },
    Picture(&'a Picture),
    Svg(&'a Svg, Area, Area),
    Text(&'a Text),
    /// A shape that is only a thin line around.
    Ring(BezPath, [u8; 4]),
    /// Drawn as one, and then made lighter.
    Together(f64, Vec<Op<'a>>),
    /// Drawn through a CSS `mix-blend-mode`.
    Blend(BlendMode, Vec<Op<'a>>),
    /// Drawn through supported CSS `filter` operations (`blur`, `drop-shadow`, `opacity`).
    Filtered(Rc<[FilterOp]>, &'a Style, Vec<Op<'a>>),
}

/// Where a box is, and what cuts it off.
#[derive(Clone)]
struct State {
    place: Affine,
    clips: Clips,
}

/// What a box has in it, apart from what is positioned.
#[derive(Default)]
struct Group<'a> {
    back: Vec<Op<'a>>,
    floats: Vec<Op<'a>>,
    front: Vec<Op<'a>>,
}

impl<'a> Group<'a> {
    fn join(self) -> Vec<Op<'a>> {
        let mut all = self.back;
        all.extend(self.floats);
        all.extend(self.front);
        all
    }
}

/// The result, before the image under it and the rest are one.
pub struct Drawn {
    /// An image that is all of the page, with its own pixels.
    pub under: Option<Arc<dyn pixels::Picture>>,
    /// What is on top of it, or all of the page.
    pub over: Option<Pixels>,
}

pub fn words(page: &Fragment) -> Vec<Word> {
    let mut order = HashMap::new();
    text_order(page, &mut order);
    let mut all = Vec::new();
    let empty_bg = BgMap::new();
    find_words(&ops(page, &empty_bg), &order, &mut all);
    // What is drawn later is not always what is read later.
    all.sort_by_key(|(at, _)| *at);
    all.into_iter().map(|(_, word)| word).collect()
}

/// The number of each text on a page in the order of the document.
fn text_order(fragment: &Fragment, order: &mut HashMap<*const Text, usize>) {
    for piece in &fragment.pieces {
        match piece {
            Piece::Text(text) => {
                order.insert(std::ptr::from_ref(text), order.len());
            }
            Piece::Block(child) | Piece::Atom(child) | Piece::Turned(_, child) => {
                text_order(child, order);
            }
            _ => {}
        }
    }
}

fn find_words(ops: &[Op], order: &HashMap<*const Text, usize>, all: &mut Vec<(usize, Word)>) {
    for op in ops {
        match &op.what {
            What::Together(_, ops) | What::Blend(_, ops) | What::Filtered(_, _, ops) => {
                find_words(ops, order, all)
            }
            What::Text(text) => {
                let top = text.baseline - text.metrics.ascent;
                let height = text.metrics.ascent + text.metrics.descent;
                let at = order.get(&std::ptr::from_ref(*text)).copied();
                let at = at.unwrap_or(usize::MAX);
                for word in text.words.iter().filter(|word| !word.text.is_empty()) {
                    let area = Area::new(word.x, top, word.x + word.width, top + height);
                    let area = op.place.transform_rect_bbox(area);
                    let word = Word {
                        text: word.text.clone(),
                        x: area.x0,
                        y: area.y0,
                        width: area.width(),
                        height: area.height(),
                    };
                    all.push((at, word));
                }
            }
            _ => {}
        }
    }
}

/// How a page becomes pixels.
struct Plan {
    /// The image that is all of the page, and keeps its pixels.
    under: Option<usize>,
    /// Where that image was on the page.
    under_rect: Option<Area>,
    size: (u32, u32),
    view: Affine,
}

/// How large a page is in pixels, see [`draw`].
pub fn size(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    scale: Scale,
) -> Result<(u32, u32), PaintError> {
    Ok(plan(&mut ops(page, bg_images), area(whole(page)), images, scale)?.size)
}

/// How many pixels a page gets.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Scale {
    /// For each CSS pixel, if no image says how many.
    Times(f64),
    /// This many from the left to the right, whatever the images have.
    Width(u32),
}

/// Leaves out what is behind an image that covers the page, as nobody can see that.
fn plan(
    ops: &mut Vec<Op>,
    whole: Area,
    images: &[Loaded],
    scale: Scale,
) -> Result<Plan, PaintError> {
    let covers = |op: &Op| match &op.what {
        What::Picture(picture) => {
            let rect = op.place.transform_rect_bbox(area(picture.rect));
            let near = |a: f64, b: f64| (a - b).abs() <= NEARLY;
            is_moved(op.place)
                && !images[picture.image].1.has_alpha()
                && near(rect.x0, whole.x0)
                && near(rect.y0, whole.y0)
                && near(rect.x1, whole.x1)
                && near(rect.y1, whole.y1)
                && op.clips.iter().all(|(place, clip)| {
                    let Clip::Rect(clip) = clip else {
                        return false;
                    };
                    let clip = place.transform_rect_bbox(*clip).inflate(NEARLY, NEARLY);
                    is_moved(*place) && clip.contains_rect(whole)
                })
        }
        _ => false,
    };
    let mut under = None;
    if let Some(at) = ops.iter().rposition(covers) {
        ops.drain(..at);
        if let What::Picture(picture) = &ops[0].what {
            let width = images[picture.image].1.size().0;
            if matches!(scale, Scale::Times(_)) || scale == Scale::Width(width) {
                let rect = ops[0].place.transform_rect_bbox(area(picture.rect));
                under = Some((picture.image, rect));
                ops.remove(0);
            }
        }
    }

    let (size, view) = if let Some((image, rect)) = under {
        let (width, height) = images[image].1.size();
        let times = (
            f64::from(width) / rect.width(),
            f64::from(height) / rect.height(),
        );
        let view =
            Affine::scale_non_uniform(times.0, times.1) * Affine::translate((-rect.x0, -rect.y0));
        ((width, height), view)
    } else {
        let scale = match scale {
            Scale::Width(width) => f64::from(width) / whole.width(),
            Scale::Times(times) => {
                // As sharp as the sharpest image, but a blurry one does not make the text blurry too.
                let mut most = 0.0_f64;
                sharpest(ops, images, &mut most);
                let times = match most > 0.0 {
                    true => times.max(most).max(1.0),
                    false => times,
                };
                times.min(f64::from(MAX_SIDE) / whole.width().max(whole.height()))
            }
        };
        let side = |side: f64| (side * scale).round().max(1.0) as u32;
        (
            (side(whole.width()), side(whole.height())),
            Affine::scale(scale),
        )
    };
    if size.0.max(size.1) > MAX_SIDE {
        return Err(PaintError::Size(format!(
            "it is {}x{} pixels large, and {MAX_SIDE} is the most",
            size.0, size.1
        )));
    }
    let under_rect = under.map(|(_, rect)| rect);
    let under = under.map(|(image, _)| image);
    Ok(Plan {
        under,
        under_rect,
        size,
        view,
    })
}

/// The path of the image that a page shows and nothing else, if it has one.
pub fn only_image(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    scale: Scale,
) -> Result<Option<String>, PaintError> {
    let mut ops = ops(page, bg_images);
    let Plan {
        under, under_rect, ..
    } = plan(&mut ops, area(whole(page)), images, scale)?;
    let Some(image) = under else {
        return Ok(None);
    };
    if !ops.is_empty() {
        return Ok(None);
    }
    let rect = under_rect.unwrap_or_default();
    let (width, height) = images[image].1.size();
    if width == 0 || height == 0 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Ok(None);
    }
    let (across, down) = (
        f64::from(width) / rect.width(),
        f64::from(height) / rect.height(),
    );
    // A stretched image would keep its old shape when its bytes are copied.
    if (across - down).abs() > across.max(down) * 0.01 {
        return Ok(None);
    }
    Ok(Some(images[image].0.clone()))
}

pub fn draw(
    page: &Fragment,
    images: &[Loaded],
    bg_images: &BgMap,
    (library, spare): (&dyn Images, &Spare),
    scale: Scale,
) -> Result<Drawn, PaintError> {
    let mut ops = ops(page, bg_images);
    let Plan {
        under, size, view, ..
    } = plan(&mut ops, area(whole(page)), images, scale)?;
    let under = under.map(|image| Arc::clone(&images[image].1));
    let over = if ops.is_empty() && under.is_some() {
        None
    } else {
        Some(render(
            &ops,
            (images, library),
            (size, spare),
            view,
            under.is_none(),
        )?)
    };
    Ok(Drawn { under, over })
}

fn area(rect: Rect) -> Area {
    Area::new(rect.x, rect.y, rect.x + rect.width, rect.y + rect.height)
}

/// The width and height of a page, which is on its side as long as its text is vertical.
pub fn size_on_page(page: &Fragment) -> (f64, f64) {
    let Rect { width, height, .. } = page.rect;
    match page.style.is_vertical() {
        true => (height, width),
        false => (width, height),
    }
}

fn whole(page: &Fragment) -> Rect {
    let (width, height) = size_on_page(page);
    Rect {
        x: 0.0,
        y: 0.0,
        width,
        height,
    }
}

/// Puts vertical text into `rect` of the page as it is seen. Its next line is on the left.
fn on_side(rect: Rect) -> Affine {
    Affine::new([0.0, 1.0, -1.0, 0.0, rect.x + rect.width, rect.y])
}

/// Puts what is upright on the page into `rect` of vertical text, from its corner on the page.
fn upright(rect: Rect) -> Affine {
    Affine::new([0.0, -1.0, 1.0, 0.0, rect.x, rect.y + rect.height])
}

/// Puts vertical text into `rect` of the page.
fn onto_page(rect: Rect, style: &Style) -> Affine {
    match style.goes_up() {
        true => upright(rect),
        false => on_side(rect),
    }
}

/// Puts what is upright on the page into `rect` of vertical text with this style.
fn off_page(rect: Rect, style: &Style) -> Affine {
    match style.goes_up() {
        true => on_side(rect),
        false => upright(rect),
    }
}

/// Whether a place is not turned, stretched or made larger.
fn is_moved(place: Affine) -> bool {
    place.as_coeffs()[..4] == [1.0, 0.0, 0.0, 1.0]
}

fn sharpest(ops: &[Op], images: &[Loaded], most: &mut f64) {
    for op in ops {
        match &op.what {
            What::Together(_, ops) | What::Blend(_, ops) | What::Filtered(_, _, ops) => {
                sharpest(ops, images, most);
            }
            What::Picture(picture) if picture.rect.width >= 1.0 => {
                let times = op.place.determinant().abs().sqrt();
                let width = f64::from(images[picture.image].1.size().0);
                if times > 0.0 {
                    *most = most.max(width / (picture.rect.width * times));
                }
            }
            _ => {}
        }
    }
}

/// All of a page from the back to the front.
fn ops<'a>(page: &'a Fragment, bg_images: &'a BgMap) -> Vec<Op<'a>> {
    let state = State {
        place: match page.style.is_vertical() {
            true => onto_page(whole(page), &page.style),
            false => Affine::IDENTITY,
        },
        clips: Rc::default(),
    };
    // The background of the root is that of the whole page, and else it is the one of `body`.
    let root = page.pieces.iter().find_map(as_block);
    let body = root.and_then(|root| root.pieces.iter().find_map(as_block));
    let canvas = [root, body]
        .into_iter()
        .flatten()
        .find(|one| one.style.has_background());
    let mut all = Vec::new();
    if let Some(canvas) = canvas {
        all.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what: What::Fill(area(page.rect), background(&canvas.style)),
        });
        let shape = area(page.rect).to_path(0.1);
        let place = area(root.map_or(page.rect, |root| root.rect));
        // Each page has all of it, but what is only there once is on the first one.
        let goes_on = canvas
            .look
            .slice
            .as_ref()
            .is_some_and(|slice| slice.above > 0.0);
        let is_there = |what: &What| match what {
            What::Tiles(_, _, [_, down], ..) | What::BgPicture(_, _, [_, down], ..) => {
                !goes_on || down.is_some()
            }
            _ => true,
        };
        let there = tiles(&canvas.style, place, &shape, bg_images).filter(is_there);
        all.extend(there.map(|what| Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        }));
    }
    let mut collect = Collect {
        canvas: canvas.map(std::ptr::from_ref),
        bg_images,
    };
    collect.context(page, state, &mut all);
    // The colors of the page are only mixed with its own background, and not with the paper.
    if has_blend(&all) {
        all = vec![Op {
            place: Affine::IDENTITY,
            clips: Rc::default(),
            what: What::Together(1.0, all),
        }];
    }
    all
}

/// Whether something is mixed with what is behind these.
fn has_blend(ops: &[Op]) -> bool {
    ops.iter().any(|op| matches!(op.what, What::Blend(..)))
}

fn as_block(piece: &Piece) -> Option<&Fragment> {
    match piece {
        Piece::Block(fragment) => Some(fragment),
        _ => None,
    }
}

/// The gradients and images behind an element from the back to the front. The first one of each is in `place`.
fn tiles<'a, 'b>(
    style: &'b Style,
    place: Area,
    shape: &'b BezPath,
    bg_images: &'b BgMap,
) -> impl Iterator<Item = What<'a>> + 'b {
    let images = style.background_image.iter().enumerate().rev();
    images.filter_map(move |(at, image)| {
        // They start again if there are more images.
        let size = style
            .background_size
            .iter()
            .cycle()
            .nth(at)
            .copied()
            .unwrap_or_default();
        let natural = match image {
            BgImage::Gradient(_) => None,
            BgImage::Url { link, base } => {
                let &(idx, (w, h), ratio_only) =
                    bg_images.get(&(base.to_string(), link.to_string()))?;
                Some((idx, w, h, ratio_only))
            }
        };
        let (width, height) = resolve_bg_size(
            size,
            place,
            natural.map(|(_, w, h, ratio_only)| (w, h, ratio_only)),
        );
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let position = style.background_position.iter().cycle().nth(at);
        let [x, y] = position.copied().unwrap_or([px(0.0); 2]);
        let repeat = style.background_repeat.iter().cycle().nth(at);
        let [along, down] = repeat.copied().unwrap_or([Repeat::Again; 2]);
        let (x, width, step_x) = repeated(along, x, width, place.width());
        let (y, height, step_y) = repeated(down, y, height, place.height());
        let (x, y) = (place.x0 + x, place.y0 + y);
        let tile = Area::new(x, y, x + width, y + height);
        match image {
            BgImage::Gradient(image) => {
                let to_stops = |stops: Vec<(f64, Color)>| -> Vec<ColorStop> {
                    stops
                        .into_iter()
                        .map(|(at, color)| (at as f32, paint(style.rgba(color))).into())
                        .collect()
                };
                let (mut gradient, xform) = match image.kind {
                    GradientKind::Linear(_) => {
                        let ([from, to], stops) = image.along((width, height));
                        let stops = to_stops(stops);
                        (
                            Gradient::new_linear((x + from.0, y + from.1), (x + to.0, y + to.1))
                                .with_stops(&*stops),
                            Affine::IDENTITY,
                        )
                    }
                    GradientKind::Radial { .. } => {
                        let ((cx, cy), (rx, ry), from, to, stops) = image.radial((width, height));
                        let (center_x, center_y) = (x + cx, y + cy);
                        let g = if image.repeat {
                            let stops = to_stops(stops);
                            Gradient::new_two_point_radial(
                                (center_x, center_y),
                                from.max(0.0) as f32,
                                (center_x, center_y),
                                to.max(0.001) as f32,
                            )
                            .with_stops(&*stops)
                        } else {
                            let stops = to_stops(stops);
                            Gradient::new_radial((center_x, center_y), to.max(0.001) as f32)
                                .with_stops(&*stops)
                        };
                        let xform = if (ry - rx).abs() > 1e-4 {
                            Affine::translate((center_x, center_y))
                                * Affine::scale_non_uniform(1.0, ry / rx)
                                * Affine::translate((-center_x, -center_y))
                        } else {
                            Affine::IDENTITY
                        };
                        (g, xform)
                    }
                    GradientKind::Conic { .. } => {
                        let ((cx, cy), (start, end), stops) = image.conic((width, height));
                        let (center_x, center_y) = (x + cx, y + cy);
                        let stops = to_stops(stops);
                        // Sweep from 0 and rotate via paint_transform so `vello_cpu` does not
                        // clamp angles crossing the 0/2π seam.
                        let g =
                            Gradient::new_sweep((center_x, center_y), 0.0, (end - start) as f32)
                                .with_stops(&*stops);
                        let xform = Affine::translate((center_x, center_y))
                            * Affine::rotate(start)
                            * Affine::translate((-center_x, -center_y));
                        (g, xform)
                    }
                };
                if image.repeat {
                    gradient = gradient.with_extend(Extend::Repeat);
                }
                Some(What::Tiles(
                    shape.clone(),
                    tile,
                    [step_x, step_y],
                    gradient,
                    xform,
                ))
            }
            BgImage::Url { .. } => {
                let (idx, _, _, _) = natural?;
                Some(What::BgPicture(
                    shape.clone(),
                    tile,
                    [step_x, step_y],
                    idx,
                    None,
                ))
            }
        }
    })
}

fn resolve_bg_size(
    size: BgSize,
    place: Area,
    natural: Option<(f64, f64, Option<f64>)>,
) -> (f64, f64) {
    let (pw, ph) = (place.width(), place.height());
    let Some((nw, nh, ratio_only)) = natural else {
        return match size {
            BgSize::Lengths([w, h]) => (w.map_or(pw, |w| w.of(pw)), h.map_or(ph, |h| h.of(ph))),
            BgSize::Auto | BgSize::Contain | BgSize::Cover => (pw, ph),
        };
    };
    if let Some(ratio) = ratio_only
        && ratio > 0.0
    {
        // CSS Images 3 §5.3: with only an intrinsic ratio and no intrinsic dimensions, `auto`
        // resolves via contain-fitting the ratio against the default object size (`place`).
        let contain = || {
            if ph > 0.0 && pw / ph > ratio {
                (ph * ratio, ph)
            } else {
                (pw, pw / ratio)
            }
        };
        let cover = || {
            if ph > 0.0 && pw / ph > ratio {
                (pw, pw / ratio)
            } else {
                (ph * ratio, ph)
            }
        };
        return match size {
            BgSize::Auto | BgSize::Contain => contain(),
            BgSize::Cover => cover(),
            BgSize::Lengths([w, h]) => match (w, h) {
                (Some(w), Some(h)) => (w.of(pw), h.of(ph)),
                (Some(w), None) => {
                    let w = w.of(pw);
                    (w, w / ratio)
                }
                (None, Some(h)) => {
                    let h = h.of(ph);
                    (h * ratio, h)
                }
                (None, None) => contain(),
            },
        };
    }
    if nw <= 0.0 || nh <= 0.0 {
        return (0.0, 0.0);
    }
    match size {
        BgSize::Auto => (nw, nh),
        BgSize::Contain => {
            let scale = (pw / nw).min(ph / nh);
            (nw * scale, nh * scale)
        }
        BgSize::Cover => {
            let scale = (pw / nw).max(ph / nh);
            (nw * scale, nh * scale)
        }
        BgSize::Lengths([w, h]) => match (w, h) {
            (Some(w), Some(h)) => (w.of(pw), h.of(ph)),
            (Some(w), None) => {
                let w = w.of(pw);
                (w, w * nh / nw)
            }
            (None, Some(h)) => {
                let h = h.of(ph);
                (h * nw / nh, h)
            }
            (None, None) => (nw, nh),
        },
    }
}

fn bg_box(
    kind: BgBox,
    whole: Area,
    border: [f64; 4],
    round: [(f64, f64); 4],
    style: &Style,
) -> (Area, [(f64, f64); 4]) {
    let [bt, br, bb, bl] = border;
    let [pt, pr, pb, pl] = style.padding((whole.width() - bl - br).max(0.0));
    let [t, r, b, l] = match kind {
        BgBox::Border | BgBox::Text => [0.0; 4],
        BgBox::Padding => [bt, br, bb, bl],
        BgBox::Content => [bt + pt, br + pr, bb + pb, bl + pl],
    };
    let area = Area::new(
        whole.x0 + l,
        whole.y0 + t,
        (whole.x1 - r).max(whole.x0 + l),
        (whole.y1 - b).max(whole.y0 + t),
    );
    let less = [(l, t), (r, t), (r, b), (l, b)];
    let corners = std::array::from_fn(|at| {
        (
            (round[at].0 - less[at].0).max(0.0),
            (round[at].1 - less[at].1).max(0.0),
        )
    });
    (area, corners)
}

/// Where the first image is along a side, how long it is there, and how far the next one is from it.
fn repeated(repeat: Repeat, place: Length, side: f64, whole: f64) -> (f64, f64, Option<f64>) {
    let at = |side: f64| place.of(whole - side);
    match repeat {
        Repeat::Once => (at(side), side, None),
        Repeat::Again => (at(side), side, Some(side)),
        Repeat::Round => {
            let side = whole / (whole / side).round().max(1.0);
            (at(side), side, Some(side))
        }
        Repeat::Space => match (whole / side + 1e-6).floor() {
            count if count < 2.0 => (at(side), side, None),
            // The first and the last one are at the edges.
            count => (0.0, side, Some((whole - side) / (count - 1.0))),
        },
    }
}

fn background(style: &Style) -> [u8; 4] {
    style.rgba(style.background_color)
}

struct Positioned<'a> {
    z: i32,
    ops: Vec<Op<'a>>,
}

struct Collect<'b> {
    /// The box whose background is already drawn.
    canvas: Option<*const Fragment>,
    bg_images: &'b BgMap,
}

impl Collect<'_> {
    /// A box that keeps all that is in it together. `state` is where the box around it is.
    fn context<'a>(&mut self, fragment: &'a Fragment, state: State, out: &mut Vec<Op<'a>>) {
        let style = &fragment.style;
        let mut state = enter(fragment, state);
        // What a filter makes of it goes further than what is in it, so all of that is cut off after it.
        let outer = match style.filter.is_empty() {
            true => Rc::default(),
            false => std::mem::take(&mut state.clips),
        };
        let mut group = Group::default();
        let mut own = Vec::new();
        self.look(fragment, &state, &mut own);
        let mut positioned = Vec::new();
        self.inside(fragment, &state, &mut group, &mut positioned);
        // It keeps the order of the document for those with the same number.
        positioned.sort_by_key(|one| one.z);
        let front = positioned.partition_point(|one| one.z < 0);
        let above = positioned.split_off(front);

        let mut all = own;
        all.extend(positioned.into_iter().flat_map(|one| one.ops));
        all.extend(group.join());
        all.extend(above.into_iter().flat_map(|one| one.ops));
        let op = |clips, what| Op {
            place: Affine::IDENTITY,
            clips,
            what,
        };
        if !style.filter.is_empty() {
            // Its shadows go to where they are on the page as it is seen.
            let place = match style.is_vertical() {
                true => state.place * off_page(fragment.rect, style),
                false => state.place,
            };
            all = vec![Op {
                place,
                clips: Rc::default(),
                what: What::Filtered(Rc::clone(&style.filter), style, all),
            }];
        }
        let clip = clip_path(fragment);
        // The page itself is one with what is behind it.
        let is_alone = fragment.node.is_some() && has_blend(&all);
        if clip.is_some() || style.opacity < 1.0 || is_alone {
            let clips = clip.map(|clip| (state.place, clip)).into_iter().collect();
            all = vec![op(Rc::new(clips), What::Together(style.opacity, all))];
        }
        if style.mix_blend_mode != BlendMode::Normal {
            all = vec![op(outer, What::Blend(style.mix_blend_mode, all))];
        } else if !outer.is_empty() {
            all = vec![op(outer, What::Together(1.0, all))];
        }
        out.extend(all);
    }

    /// The background and borders of a box.
    fn look<'a>(&self, fragment: &'a Fragment, state: &State, out: &mut Vec<Op<'a>>) {
        if fragment.style.visibility != Visibility::Visible {
            return;
        }
        let less = fragment
            .look
            .legend
            .as_ref()
            .map_or((0.0, 0.0), |legend| legend.less);
        let rect = Rect {
            x: 0.0,
            y: less.0,
            width: fragment.rect.width,
            height: fragment.rect.height - less.0 - less.1,
        };
        let is_drawn = self.canvas == Some(std::ptr::from_ref(fragment));
        let border = fragment.style.border();
        let uncut = match &fragment.look.slice {
            Some(slice) => {
                let mut whole = area(rect);
                whole.y0 -= slice.above;
                whole.y1 = whole.y0 + slice.height;
                (
                    whole,
                    [slice.border.0, border[1], slice.border.1, border[3]],
                )
            }
            None => (area(rect), border),
        };
        let state = if fragment.style.background_clip == BgBox::Text && !is_drawn {
            let mut path = BezPath::new();
            text_clip_path(fragment, Affine::IDENTITY, &mut path);
            if !path.elements().is_empty() {
                let mut clips = (*state.clips).clone();
                clips.push((state.place, Clip::Path(path, Fill::NonZero)));
                let clipped = State {
                    place: state.place,
                    clips: Rc::new(clips),
                };
                look_inner(
                    &fragment.style,
                    rect,
                    border,
                    true,
                    false,
                    uncut,
                    &clipped,
                    self.bg_images,
                    out,
                );
            }
            state
        } else {
            state
        };
        let fill = !is_drawn && fragment.style.background_clip != BgBox::Text;
        look_inner(
            &fragment.style,
            rect,
            border,
            fill,
            true,
            uncut,
            state,
            self.bg_images,
            out,
        );
        let mut state = state.clone();
        if let Some(legend) = &fragment.look.legend {
            let mut path = area(rect).to_path(0.1);
            path.extend(area(legend.gap).to_path(0.1));
            let mut clips = (*state.clips).clone();
            clips.push((state.place, Clip::Path(path, Fill::EvenOdd)));
            state.clips = Rc::new(clips);
        }
        if !border_image(&fragment.style, rect, uncut, &state, self.bg_images, out) {
            borders(&fragment.style, rect, border, &state, out);
        }
    }

    fn inside<'a>(
        &mut self,
        fragment: &'a Fragment,
        state: &State,
        group: &mut Group<'a>,
        positioned: &mut Vec<Positioned<'a>>,
    ) {
        let mut state = state.clone();
        let has_image = fragment
            .pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Picture(_) | Piece::Svg(..)));
        let round_clip = fragment.style.is_round() && (fragment.style.clips() || has_image);
        if fragment.style.clips() || round_clip {
            let [bt, br, bb, bl] = fragment.style.border();
            let [pt, pr, pb, pl] = if has_image && !fragment.style.clips() {
                fragment.style.padding(fragment.rect.width)
            } else {
                [0.0; 4]
            };
            let (top, right, bottom, left) = (bt + pt, br + pr, bb + pb, bl + pl);
            let (width, height) = (fragment.rect.width, fragment.rect.height);
            let inside = Area::new(
                left,
                top,
                (width - right).max(left),
                (height - bottom).max(top),
            );
            let clip = if round_clip {
                let round = fragment.style.corners((width, height));
                let less = [(left, top), (right, top), (right, bottom), (left, bottom)];
                let corners = std::array::from_fn(|at| {
                    (
                        (round[at].0 - less[at].0).max(0.0),
                        (round[at].1 - less[at].1).max(0.0),
                    )
                });
                Clip::Path(rounded(inside, corners), Fill::NonZero)
            } else {
                Clip::Rect(inside)
            };
            let mut clips = (*state.clips).clone();
            clips.push((state.place, clip));
            state.clips = Rc::new(clips);
        }
        let is_shown = fragment.style.visibility == Visibility::Visible;
        let op = |what| Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        };
        for piece in &fragment.pieces {
            match piece {
                Piece::Block(child) | Piece::Atom(child) => {
                    let style = &child.style;
                    // What is in `flex` or `grid` is painted like a box in a line.
                    let is_atom =
                        matches!(piece, Piece::Atom(_)) || fragment.style.display.has_boxes();
                    let is_float = child.is_float();
                    let keeps = style.has_transform()
                        || style.has_effects()
                        || style.isolated
                        || (style.is_positioned() && style.z_index.is_some());
                    if keeps {
                        let mut ops = Vec::new();
                        self.context(child, state.clone(), &mut ops);
                        let z = style.z_index.filter(|_| style.is_positioned());
                        let z = z.unwrap_or(0);
                        positioned.push(Positioned { z, ops });
                    } else if style.is_positioned() || is_atom || is_float {
                        // Its place is before those of what is in it.
                        let at = positioned.len();
                        if style.is_positioned() {
                            positioned.push(Positioned {
                                z: 0,
                                ops: Vec::new(),
                            });
                        }
                        let state = enter(child, state.clone());
                        let mut ops = Vec::new();
                        self.look(child, &state, &mut ops);
                        let mut own = Group::default();
                        self.inside(child, &state, &mut own, positioned);
                        ops.extend(own.join());
                        match style.is_positioned() {
                            true => positioned[at].ops = ops,
                            false if is_float => group.floats.extend(ops),
                            false => group.front.extend(ops),
                        }
                    } else {
                        let state = enter(child, state.clone());
                        self.look(child, &state, &mut group.back);
                        self.inside(child, &state, group, positioned);
                    }
                }
                Piece::Inline(style, rect, border, bg_offset) => {
                    if style.visibility == Visibility::Visible {
                        let mut whole = area(*rect);
                        whole.x0 -= bg_offset;
                        look_sliced(
                            style,
                            *rect,
                            *border,
                            true,
                            (whole, *border),
                            &state,
                            self.bg_images,
                            &mut group.front,
                        );
                    }
                }
                Piece::Edge(style, rect, border) => {
                    if style.visibility == Visibility::Visible {
                        look(
                            style,
                            *rect,
                            *border,
                            true,
                            &state,
                            self.bg_images,
                            &mut group.front,
                        );
                    }
                }
                Piece::Text(text) => group.front.push(op(What::Text(text))),
                Piece::Picture(picture) if is_shown => {
                    group.front.push(op(What::Picture(picture)));
                }
                Piece::Svg(drawing, rect, clip) if is_shown => {
                    group
                        .front
                        .push(op(What::Svg(drawing, area(*rect), area(*clip))));
                }
                Piece::Dot(style, kind, rect) if is_shown => {
                    let color = style.rgba(style.color);
                    let whole = area(*rect);
                    let round = Ellipse::from_rect(whole).to_path(0.01);
                    group.front.push(op(match kind {
                        ListStyle::Circle => What::Ring(round, color),
                        ListStyle::Square => What::Fill(whole, color),
                        _ => What::Shape(round, color),
                    }));
                }
                Piece::Turned(rect, child) => {
                    let place = match child.style.is_vertical() {
                        true => onto_page(*rect, &child.style),
                        false => off_page(*rect, &fragment.style),
                    };
                    let state = State {
                        place: state.place * place,
                        ..state.clone()
                    };
                    self.context(child, state, &mut group.front);
                }
                Piece::Triangle(style, rect, open) if is_shown => {
                    let color = style.rgba(style.color);
                    let mut path = BezPath::new();
                    let points = match open {
                        true => [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
                        false if style.is_rtl() => [(1.0, 0.0), (0.14, 0.5), (1.0, 1.0)],
                        false => [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
                    };
                    let [a, b, c] =
                        points.map(|(x, y)| (rect.x + x * rect.width, rect.y + y * rect.height));
                    path.move_to(a);
                    path.line_to(b);
                    path.line_to(c);
                    path.close_path();
                    group.front.push(op(What::Shape(path, color)));
                }
                Piece::Picture(_)
                | Piece::Svg(..)
                | Piece::Dot(..)
                | Piece::Triangle(..)
                | Piece::Line(..) => {}
            }
        }
    }
}

/// Goes into the coordinates of a box.
fn enter(fragment: &Fragment, state: State) -> State {
    let Rect {
        x,
        y,
        width,
        height,
    } = fragment.rect;
    let mut place = state.place * Affine::translate((x, y));
    if fragment.style.has_transform() {
        // The book says it for the page as it is seen.
        let is_vertical = fragment.style.is_vertical();
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            ..fragment.rect
        };
        let own = off_page(whole, &fragment.style);
        let (width, height) = match is_vertical {
            true => (height, width),
            false => (width, height),
        };
        if is_vertical {
            place *= own;
        }
        let [left, top] = fragment.style.transform_origin;
        let origin = Point::new(left.of(width), top.of(height)).to_vec2();
        place *= Affine::translate(origin);
        place *= Affine::new(fragment.style.transformed((width, height)));
        place *= Affine::translate(-origin);
        if is_vertical {
            place *= own.inverse();
        }
    }
    State { place, ..state }
}

/// What `clip-path` leaves of a box, in its coordinates.
fn clip_path(fragment: &Fragment) -> Option<Clip> {
    let style = &fragment.style;
    let ClipPath { shape, area: kind } = style.clip_path.as_ref()?;
    let own = area(Rect {
        x: 0.0,
        y: 0.0,
        ..fragment.rect
    });
    let round = style.corners((own.width(), own.height()));
    let (inside, corners) = bg_box(*kind, own, style.border(), round, style);
    // The book says it for the page as it is seen.
    let turn = match style.is_vertical() {
        true => off_page(
            Rect {
                x: 0.0,
                y: 0.0,
                ..fragment.rect
            },
            style,
        ),
        false => Affine::IDENTITY,
    };
    let seen = turn.inverse().transform_rect_bbox(inside);
    let (x, y, width, height) = (seen.x0, seen.y0, seen.width(), seen.height());
    let round_path = |radius: (f64, f64), center: (f64, f64)| {
        // An ellipse without a size would be no path, and that would not clip.
        let radius = (radius.0.max(1e-6), radius.1.max(1e-6));
        Ellipse::new((x + center.0, y + center.1), radius, 0.0).to_path(0.01)
    };
    let (mut path, rule) = match shape {
        BasicShape::None => return Some(Clip::Path(rounded(inside, corners), Fill::NonZero)),
        BasicShape::Circle { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let whole = width.hypot(height) / std::f64::consts::SQRT_2;
            let radius = radius.of(&[cx, width - cx, cy, height - cy], whole);
            (round_path((radius, radius), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Ellipse { radius, center } => {
            let (cx, cy) = (center[0].of(width), center[1].of(height));
            let across = radius[0].of(&[cx, width - cx], width);
            let down = radius[1].of(&[cy, height - cy], height);
            (round_path((across, down), (cx, cy)), Fill::NonZero)
        }
        BasicShape::Inset([top, right, bottom, left], corners) => {
            let (x0, y0) = (left.of(width), top.of(height));
            let x1 = (width - right.of(width)).max(x0);
            let y1 = (height - bottom.of(height)).max(y0);
            let corners = (**corners).map(|[across, down]| (across.of(width), down.of(height)));
            let corners = fitting(corners, (x1 - x0, y1 - y0));
            let inside = Area::new(x + x0, y + y0, x + x1, y + y1);
            (rounded(inside, corners), Fill::NonZero)
        }
        BasicShape::Polygon(is_even_odd, points) => {
            let mut path = BezPath::new();
            for (at, [across, down]) in points.iter().enumerate() {
                let point = (x + across.of(width), y + down.of(height));
                match at {
                    0 => path.move_to(point),
                    _ => path.line_to(point),
                }
            }
            path.close_path();
            (path, rule_of(*is_even_odd))
        }
        BasicShape::Path(is_even_odd, path) => {
            (Affine::translate((x, y)) * path, rule_of(*is_even_odd))
        }
    };
    path.apply_affine(turn);
    Some(Clip::Path(path, rule))
}

fn rule_of(is_even_odd: bool) -> Fill {
    match is_even_odd {
        true => Fill::EvenOdd,
        false => Fill::NonZero,
    }
}

fn text_clip_path(fragment: &Fragment, place: Affine, out: &mut BezPath) {
    for piece in &fragment.pieces {
        match piece {
            Piece::Text(text) if text.style.visibility == Visibility::Visible => {
                let mut path = BezPath::new();
                for &(glyph, x, y) in &text.glyphs {
                    text.face
                        .outline(glyph, text.size, (x, y), text.stand, &mut path);
                }
                if place != Affine::IDENTITY {
                    path.apply_affine(place);
                }
                out.extend(path);
            }
            Piece::Block(child) | Piece::Atom(child) => {
                let next = place * Affine::translate((child.rect.x, child.rect.y));
                text_clip_path(child, next, out);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn look<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    look_inner(
        style,
        rect,
        border,
        fill,
        true,
        (area(rect), border),
        state,
        bg_images,
        out,
    );
    let uncut = (area(rect), border);
    if !border_image(style, rect, uncut, state, bg_images, out) {
        borders(style, rect, border, state, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn look_sliced<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    uncut: (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    look_inner(
        style, rect, border, fill, true, uncut, state, bg_images, out,
    );
    let uncut = (area(rect), border);
    if !border_image(style, rect, uncut, state, bg_images, out) {
        borders(style, rect, border, state, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn look_inner<'a>(
    style: &Style,
    rect: Rect,
    border: [f64; 4],
    fill: bool,
    draw_chrome: bool,
    uncut: (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) {
    let mut add = |what| {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        });
    };
    let whole = area(rect);
    let color = background(style);
    let round = style.corners((rect.width, rect.height));
    let is_round = style.is_round();
    if fill && draw_chrome {
        let is_vertical = style.is_vertical();
        let box_offset = |x: f64, y: f64| -> (f64, f64) {
            if is_vertical {
                match style.writing_mode {
                    WritingMode::SidewaysLeft => (-y, x),
                    _ => (y, -x),
                }
            } else {
                (x, y)
            }
        };
        for shadow in style.box_shadow.iter().rev().filter(|s| !s.inset) {
            let spread = shadow.spread.value.clamp(-512.0, 512.0);
            let (ox, oy) = box_offset(shadow.x.value, shadow.y.value);
            let shifted = Area::new(
                whole.x0 + ox - spread,
                whole.y0 + oy - spread,
                whole.x1 + ox + spread,
                whole.y1 + oy + spread,
            );
            let s_round = round.map(|(rx, ry)| {
                if rx <= 0.0 && ry <= 0.0 {
                    (0.0, 0.0)
                } else {
                    ((rx + spread).max(0.0), (ry + spread).max(0.0))
                }
            });
            add(What::BoxShadow {
                outer: shifted,
                outer_round: s_round,
                inner: whole,
                inner_round: round,
                blur: shadow.blur.value,
                color: style.rgba(shadow.color),
                inset: false,
            });
        }
    }
    if fill && color[3] > 0 {
        let (clip_area, clip_round) = bg_box(style.background_clip, whole, border, round, style);
        match is_round {
            true => add(What::Shape(rounded(clip_area, clip_round), color)),
            false => add(What::Fill(clip_area, color)),
        }
    }
    let mut vbg_ops: Vec<(Affine, What<'a>)> = Vec::new();
    if fill && !style.background_image.is_empty() {
        let (mut origin_area, _) = bg_box(style.background_origin, uncut.0, uncut.1, round, style);
        let (clip_area, clip_round) = bg_box(style.background_clip, whole, border, round, style);
        if style.background_fixed {
            let page_origin = state.place.inverse() * Point::ZERO;
            origin_area = Area::new(
                page_origin.x,
                page_origin.y,
                page_origin.x + origin_area.width().max(rect.width),
                page_origin.y + origin_area.height().max(rect.height),
            );
        }
        let shape = rounded(clip_area, clip_round);
        if style.is_vertical() {
            let whole_rect = Rect {
                x: 0.0,
                y: 0.0,
                width: rect.width,
                height: rect.height,
            };
            let own = off_page(whole_rect, style);
            let inv = own.inverse();
            let to_phys = |a: Area| {
                let p0 = inv * Point::new(a.x0, a.y0);
                let p1 = inv * Point::new(a.x1, a.y1);
                Area::new(
                    p0.x.min(p1.x),
                    p0.y.min(p1.y),
                    p0.x.max(p1.x),
                    p0.y.max(p1.y),
                )
            };
            let phys_origin = to_phys(origin_area);
            let mut phys_shape = shape.clone();
            phys_shape.apply_affine(inv);
            let place = state.place * own;
            vbg_ops.extend(tiles(style, phys_origin, &phys_shape, bg_images).map(|w| (place, w)));
        } else {
            tiles(style, origin_area, &shape, bg_images).for_each(&mut add);
        }
    }
    drop(add);
    for (place, what) in vbg_ops {
        out.push(Op {
            place,
            clips: Rc::clone(&state.clips),
            what,
        });
    }
    let mut add = |what| {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        });
    };
    if fill && draw_chrome {
        let (padding_area, padding_round) = bg_box(BgBox::Padding, whole, border, round, style);
        for shadow in style.box_shadow.iter().rev().filter(|s| s.inset) {
            let spread = shadow.spread.value.clamp(-512.0, 512.0);
            let (ox, oy) = (shadow.x.value, shadow.y.value);
            let inner = Area::new(
                padding_area.x0 + ox + spread,
                padding_area.y0 + oy + spread,
                padding_area.x1 + ox - spread,
                padding_area.y1 + oy - spread,
            );
            let i_round =
                padding_round.map(|(rx, ry)| ((rx - spread).max(0.0), (ry - spread).max(0.0)));
            add(What::BoxShadow {
                outer: padding_area,
                outer_round: padding_round,
                inner,
                inner_round: i_round,
                blur: shadow.blur.value,
                color: style.rgba(shadow.color),
                inset: true,
            });
        }
    }
    if draw_chrome
        && !matches!(style.outline_style, BorderStyle::None | BorderStyle::Hidden)
        && style.outline_width.value > 0.0
    {
        let width = style.outline_width.value.floor().max(1.0);
        let offset = style.outline_offset.value;
        let grow = |amount: f64| {
            let area = Area::new(
                whole.x0 - amount,
                whole.y0 - amount,
                whole.x1 + amount,
                whole.y1 + amount,
            );
            let corners = round.map(|(rx, ry)| {
                if rx > 0.0 && ry > 0.0 {
                    ((rx + amount).max(0.0), (ry + amount).max(0.0))
                } else {
                    (0.0, 0.0)
                }
            });
            (area, corners)
        };
        let color = style.rgba(style.outline_color);
        let path = match style.outline_style {
            line @ (BorderStyle::Inset
            | BorderStyle::Outset
            | BorderStyle::Groove
            | BorderStyle::Ridge) => {
                let (area, corners) = grow(offset + width);
                let [top_left, top_right, bottom_right, bottom_left] =
                    corners.map(|(x, y)| [px(x), px(y)]);
                let color = Color::Rgba(color);
                let own = Style {
                    border_top_style: line,
                    border_right_style: line,
                    border_bottom_style: line,
                    border_left_style: line,
                    border_top_color: color,
                    border_right_color: color,
                    border_bottom_color: color,
                    border_left_color: color,
                    top_left,
                    top_right,
                    bottom_right,
                    bottom_left,
                    ..Style::default()
                };
                let rect = Rect {
                    x: area.x0,
                    y: area.y0,
                    width: area.width(),
                    height: area.height(),
                };
                return borders(&own, rect, [width; 4], state, out);
            }
            style @ (BorderStyle::Dashed | BorderStyle::Dotted) => {
                let (area, corners) = grow(offset + width / 2.0);
                dashed(&rounded(area, corners), width, style)
            }
            BorderStyle::Double if width >= 3.0 => {
                let line = ((width + 1.0) / 3.0).floor();
                let (o1, c1) = grow(offset + width);
                let (i1, ci1) = grow(offset + width - line);
                let (o2, c2) = grow(offset + line);
                let (i2, ci2) = grow(offset);
                let mut path = rounded(o1, c1);
                path.extend(rounded(i1, ci1).reverse_subpaths());
                path.extend(rounded(o2, c2));
                path.extend(rounded(i2, ci2).reverse_subpaths());
                path
            }
            _ if style.outline_auto => {
                // Chrome draws `outline: auto` as a 2px rounded focus ring straddling the box edge.
                let r = 3.0;
                let (outer, _) = grow(offset + width - 1.0);
                let (inner, _) = grow(offset - 1.0);
                let oc = [(r, r); 4];
                let ir = (r - width).max(0.0);
                let ic = [(ir, ir); 4];
                let mut path = rounded(outer, oc);
                path.extend(rounded(inner, ic).reverse_subpaths());
                path
            }
            _ => {
                let (outer, oc) = grow(offset + width);
                let (inner, ic) = grow(offset);
                let mut path = rounded(outer, oc);
                path.extend(rounded(inner, ic).reverse_subpaths());
                path
            }
        };
        add(What::Shape(path, color));
    }
}

/// The image that a box has in place of its borders. It is `false` if there is none.
fn border_image<'a>(
    style: &Style,
    rect: Rect,
    (whole, border): (Area, [f64; 4]),
    state: &State,
    bg_images: &BgMap,
    out: &mut Vec<Op<'a>>,
) -> bool {
    let Some(source) = style.border_image.as_deref() else {
        return false;
    };
    // A part of a box that is on more than one page has a part of the image, but that can go out of its sides.
    let shown = area(rect);
    let far = |is_cut: bool, edge: f64, outside: f64| if is_cut { edge } else { outside };
    let shown = Area::new(
        far(whole.x0 < shown.x0, shown.x0, -1e6),
        far(whole.y0 < shown.y0, shown.y0, -1e6),
        far(whole.x1 > shown.x1, shown.x1, 1e6),
        far(whole.y1 > shown.y1, shown.y1, 1e6),
    );
    // The sides are those of the page, also in vertical text.
    let [top, right, bottom, left] = border;
    let (whole, shown, border, place) = match style.is_vertical() {
        false => (whole, shown, border, state.place),
        true => {
            let own = off_page(rect, style);
            let back = own.inverse();
            let border = match style.goes_up() {
                true => [right, bottom, left, top],
                false => [left, top, right, bottom],
            };
            let turned = |area| back.transform_rect_bbox(area);
            (turned(whole), turned(shown), border, state.place * own)
        }
    };
    let side = |side: ImageSide, border: f64, natural: f64, whole: f64| match side {
        ImageSide::Auto => natural,
        ImageSide::Times(times) => times * border,
        ImageSide::Length(length) => length.of(whole),
    };
    let outset = style.border_image_outset.as_deref();
    let outset = outset.map_or([0.0; 4], |outset| {
        std::array::from_fn(|at| side(outset[at], border[at], 0.0, 0.0))
    });
    let whole = Area::new(
        whole.x0 - outset[3],
        whole.y0 - outset[0],
        whole.x1 + outset[1],
        whole.y1 + outset[2],
    );

    let picture = match source {
        BgImage::Gradient(_) => None,
        BgImage::Url { link, base } => {
            let Some(&found) = bg_images.get(&(base.to_string(), link.to_string())) else {
                return false;
            };
            Some(found)
        }
    };
    let (width, height) = resolve_bg_size(
        BgSize::Auto,
        whole,
        picture.map(|(_, (width, height), ratio)| (width, height, ratio)),
    );
    if width <= 0.0 || height <= 0.0 {
        return false;
    }
    let along = |at: usize| if at % 2 == 0 { height } else { width };
    let cuts = style
        .border_image_slice
        .as_deref()
        .copied()
        .unwrap_or_default();
    let sides = style.border_image_width.as_deref();
    let sides = sides.copied().unwrap_or([ImageSide::Times(1.0); 4]);
    let slice: [f64; 4] = std::array::from_fn(|at| {
        let slice = cuts.sides[at].of(along(at));
        slice.min(along(at))
    });
    let mut wide: [f64; 4] = std::array::from_fn(|at| {
        let natural = if picture.is_some() {
            slice[at]
        } else {
            border[at]
        };
        let whole = if at % 2 == 0 {
            whole.height()
        } else {
            whole.width()
        };
        side(sides[at], border[at], natural, whole)
    });
    // All of them get smaller if two of them do not fit next to each other.
    let fits = (whole.width() / (wide[1] + wide[3])).min(whole.height() / (wide[0] + wide[2]));
    if fits < 1.0 {
        wide = wide.map(|side| side * fits);
    }

    let from = (
        [0.0, slice[3], width - slice[1], width],
        [0.0, slice[0], height - slice[2], height],
    );
    let onto = (
        [whole.x0, whole.x0 + wide[3], whole.x1 - wide[1], whole.x1],
        [whole.y0, whole.y0 + wide[0], whole.y1 - wide[2], whole.y1],
    );
    // How much larger the sides are than in the image, which the middle also gets.
    let times = |at: usize| (slice[at] > 0.0 && wide[at] > 0.0).then(|| wide[at] / slice[at]);
    let middle = |one: usize, other: usize| times(one).or(times(other)).unwrap_or(1.0);
    let (across, down) = (
        [times(0), Some(middle(0, 2)), times(2)],
        [times(3), Some(middle(3, 1)), times(1)],
    );
    for row in 0..3 {
        for column in 0..3 {
            if (row, column) == (1, 1) && !cuts.fill {
                continue;
            }
            let part = |(x, y): ([f64; 4], [f64; 4])| {
                Area::new(x[column], y[row], x[column + 1], y[row + 1])
            };
            let (from, onto) = (part(from), part(onto));
            let is_there = |area: Area| area.x1 > area.x0 && area.y1 > area.y0;
            if !is_there(from) || !is_there(onto) {
                continue;
            }
            let [repeat_x, repeat_y] = style.border_image_repeat;
            let x = spread(
                repeat_x,
                column == 1,
                from.width(),
                across[row],
                onto.width(),
            );
            let y = spread(
                repeat_y,
                row == 1,
                from.height(),
                down[column],
                onto.height(),
            );
            let (Some((x, side_x, step_x)), Some((y, side_y, step_y))) = (x, y) else {
                continue;
            };
            // From the pixels of the image to where the first one is.
            let (scale_x, scale_y) = (side_x / from.width(), side_y / from.height());
            let own = Affine::translate((onto.x0 + x, onto.y0 + y))
                * Affine::scale_non_uniform(scale_x, scale_y)
                * Affine::translate((-from.x0, -from.y0));
            let seen = onto.intersect(shown);
            if !is_there(seen) {
                continue;
            }
            let shape = own.inverse().transform_rect_bbox(seen).to_path(0.1);
            let steps = [
                step_x.map(|step| step / scale_x),
                step_y.map(|step| step / scale_y),
            ];
            let what = match picture {
                Some((at, ..)) => {
                    let share = Area::new(
                        from.x0 / width,
                        from.y0 / height,
                        from.x1 / width,
                        from.y1 / height,
                    );
                    Some(What::BgPicture(shape, from, steps, at, Some(share)))
                }
                None => {
                    let one = Style {
                        background_image: Rc::new(vec![source.clone()]),
                        color: style.color,
                        ..Style::default()
                    };
                    let whole = Area::new(0.0, 0.0, width, height);
                    let found = tiles(&one, whole, &shape, bg_images).next();
                    found.map(|what| match what {
                        What::Tiles(shape, _, _, gradient, by) => {
                            What::Tiles(shape, from, steps, gradient, by)
                        }
                        other => other,
                    })
                }
            };
            out.extend(what.map(|what| Op {
                place: place * own,
                clips: Rc::clone(&state.clips),
                what,
            }));
        }
    }
    true
}

/// Where the first of the same parts of a side starts, how long one is, and how far the next one is from that.
/// `times` is how much larger one gets to be as wide as the side.
fn spread(
    repeat: Repeat,
    is_middle: bool,
    from: f64,
    times: Option<f64>,
    whole: f64,
) -> Option<(f64, f64, Option<f64>)> {
    let side = from * times.unwrap_or(1.0);
    match repeat {
        _ if !is_middle => Some((0.0, whole, None)),
        Repeat::Once => Some((0.0, whole, None)),
        Repeat::Again => Some(((whole - side) / 2.0, side, Some(side))),
        Repeat::Round => {
            let side = whole / (whole / side).round().max(1.0);
            Some((0.0, side, Some(side)))
        }
        Repeat::Space => {
            let count = (whole / side + 1e-6).floor();
            let gap = (whole - side * count) / (count + 1.0);
            (count > 0.0).then_some((gap, side, Some(side + gap)))
        }
    }
}

/// The borders of a box.
fn borders<'a>(style: &Style, rect: Rect, border: [f64; 4], state: &State, out: &mut Vec<Op<'a>>) {
    if border == [0.0; 4] {
        return;
    }
    let mut add = |what| {
        out.push(Op {
            place: state.place,
            clips: Rc::clone(&state.clips),
            what,
        });
    };
    let whole = area(rect);
    let round = style.corners((rect.width, rect.height));
    let is_round = style.is_round();
    // What is left of a box without a part of its borders, from its outside.
    let inset = |part: f64| {
        let [top, right, bottom, left] = border.map(|side| side * part);
        let area = Area::new(
            whole.x0 + left,
            whole.y0 + top,
            whole.x1 - right,
            whole.y1 - bottom,
        );
        let less = [(left, top), (right, top), (right, bottom), (left, bottom)];
        let mut corners = round;
        for (corner, less) in corners.iter_mut().zip(less) {
            *corner = ((corner.0 - less.0).max(0.0), (corner.1 - less.1).max(0.0));
        }
        (area, corners)
    };
    let (colors, styles) = (style.border_colors(), style.border_styles());
    let there: Vec<usize> = (0..4).filter(|&side| border[side] > 0.0).collect();
    let (color, look) = (colors[there[0]], styles[there[0]]);
    let all_same = there.iter().all(|&side| colors[side] == color);
    let is_even = border == [border[0]; 4];
    let same_look = there.iter().all(|&side| styles[side] == look);
    let is_flat = |style| {
        !matches!(
            style,
            BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge
        )
    };
    let one_look =
        all_same && same_look && is_flat(look) && (is_even || look == BorderStyle::Solid);
    let is_line = |style| matches!(style, BorderStyle::Dashed | BorderStyle::Dotted);
    if is_round && one_look {
        let ring = |from: f64, to: f64| {
            let (outside, inside) = (inset(from), inset(to));
            let mut path = rounded(outside.0, outside.1);
            path.extend(rounded(inside.0, inside.1).reverse_subpaths());
            path
        };
        let path = match look {
            style if is_line(style) => {
                let (area, corners) = inset(0.5);
                dashed(&rounded(area, corners), border[0], style)
            }
            BorderStyle::Double if border[0] >= 3.0 => {
                let line = ((border[0] + 1.0) / 3.0).floor() / border[0];
                let mut path = ring(0.0, line);
                path.extend(ring(1.0 - line, 1.0));
                path
            }
            _ => ring(0.0, 1.0),
        };
        add(What::Shape(path, color));
        return;
    }

    // The corners of a box from the top left one, each cut in two where the borders next to it meet.
    let halves = |part: f64| -> [[CubicBez; 2]; 4] {
        let (area, sizes) = inset(part);
        let (outside, inside) = (inset(0.0).0, inset(1.0).0);
        std::array::from_fn(|at| {
            let curve = corner(area, sizes[at], at);
            let (from, to) = (point(outside, at), point(inside, at));
            // On which side of the line through both corners of the borders it is.
            let line = to - from;
            let side = |t: f64| line.cross(curve.eval(t) - from);
            let (mut low, mut high) = (0.0, 1.0);
            let first = side(0.0);
            for _ in 0..24 {
                let middle = (low + high) / 2.0;
                match side(middle) * first > 0.0 {
                    true => low = middle,
                    false => high = middle,
                }
            }
            [curve.subsegment(0.0..low), curve.subsegment(low..1.0)]
        })
    };
    // The outline of a side, with its half of both corners.
    let along = |halves: &[[CubicBez; 2]; 4], side: usize| {
        let (first, last) = (halves[side][1], halves[(side + 1) % 4][0]);
        let mut path = BezPath::new();
        path.move_to(first.p0);
        path.curve_to(first.p1, first.p2, first.p3);
        path.line_to(last.p0);
        path.curve_to(last.p1, last.p2, last.p3);
        path
    };
    let mut path = BezPath::new();
    for side in 0..4 {
        if border[side] <= 0.0 {
            continue;
        }
        let next = (side + 1) % 4;
        let band = |from: f64, to: f64| {
            let mut path = along(&halves(from), side);
            let back = along(&halves(to), side).reverse_subpaths();
            for (at, one) in back.iter().enumerate() {
                match one {
                    PathEl::MoveTo(start) if at == 0 => path.line_to(start),
                    other => path.push(other),
                }
            }
            path.close_path();
            path
        };
        // The light is at the top left of the page as it is seen.
        let seen = match style.writing_mode {
            WritingMode::Horizontal => side,
            WritingMode::SidewaysLeft => (side + 3) % 4,
            _ => next,
        };
        let is_dark = |inset: bool| (seen == 0 || seen == 3) == inset;
        let shade = |inset: bool| shaded(colors[side], is_dark(inset));
        match styles[side] {
            style if is_line(style) => {
                let mut line = along(&halves(0.5), side);
                // Without a border next to it, it still ends inside of the box.
                if !is_round && styles[side] == BorderStyle::Dotted && border[side] > 3.0 {
                    let middle = inset(0.5).0;
                    let (mut start, mut end) = (point(middle, side), point(middle, next));
                    let by = (end - start).normalize() * (border[side] / 2.0);
                    if border[(side + 3) % 4] == 0.0 {
                        start += by;
                    }
                    if border[next] == 0.0 {
                        end -= by;
                    }
                    line = BezPath::new();
                    line.move_to(start);
                    line.line_to(end);
                }
                path.extend(dashed(&line, border[side], style));
            }
            BorderStyle::Double if border[side] >= 3.0 => {
                let line = ((border[side] + 1.0) / 3.0).floor() / border[side];
                path.extend(band(0.0, line));
                path.extend(band(1.0 - line, 1.0));
            }
            style @ (BorderStyle::Inset | BorderStyle::Outset) => {
                add(What::Shape(
                    band(0.0, 1.0),
                    shade(style == BorderStyle::Inset),
                ));
            }
            // One that is thinner has no room for both halves.
            style @ (BorderStyle::Groove | BorderStyle::Ridge) if border[side] >= 2.0 => {
                let is_groove = style == BorderStyle::Groove;
                let half = (border[side] / 2.0).ceil() / border[side];
                add(What::Shape(band(0.0, half), shade(is_groove)));
                add(What::Shape(band(half, 1.0), shade(!is_groove)));
            }
            _ => path.extend(band(0.0, 1.0)),
        }
        // As one shape, the sides have no line where they meet.
        if !all_same {
            let path = std::mem::take(&mut path);
            add(What::Shape(path, colors[side]));
        }
    }
    if all_same && color[3] > 0 {
        add(What::Shape(path, color));
    }
}

/// The color of a side of a border that looks as if it had a height. The rules are what Chromium 159 does
/// with 34 colors.
fn shaded([r, g, b, a]: [u8; 4], is_dark: bool) -> [u8; 4] {
    let times = |color: [u8; 3], by: fn(f64) -> f64| {
        let most = f64::from(color.into_iter().max().unwrap_or_default()) / 255.0;
        color.map(|one| (f64::from(one) * by(most) / most).round() as u8)
    };
    let lighter = |color: [u8; 3]| match color {
        [0, 0, 0] => [84; 3],
        _ => times(color, |most| (most + 0.33).min(1.0)),
    };
    let part = |one: u8| match f64::from(one) / 255.0 {
        one if one <= 0.04045 => one / 12.92,
        one => ((one + 0.055) / 1.055).powf(2.4),
    };
    let light = 0.2126 * part(r) + 0.7152 * part(g) + 0.0722 * part(b);
    let color = [r, g, b];
    let [r, g, b] = match (is_dark, light) {
        // Nothing is darker than one of these, so both sides get lighter.
        (true, ..0.0145) => lighter(color),
        (false, ..0.0145) => lighter(lighter(color)),
        (true, _) => times(color, |most| (most - 0.33).max(0.0)),
        (false, ..0.8) => lighter(color),
        (false, _) => color,
    };
    [r, g, b, a]
}

/// A corner of a box, from the top left one on.
fn point(area: Area, at: usize) -> Point {
    match at {
        0 => Point::new(area.x0, area.y0),
        1 => Point::new(area.x1, area.y0),
        2 => Point::new(area.x1, area.y1),
        _ => Point::new(area.x0, area.y1),
    }
}

/// How far the handles of a curve are away for a quarter of a circle.
const HANDLE: f64 = 0.552_284_75;

/// The curve around a corner of a box, clockwise. One that is not round is only a point.
fn corner(area: Area, (wide, high): (f64, f64), at: usize) -> CubicBez {
    let corner = point(area, at);
    // From the corner to where the curve starts and ends.
    let (start, end) = match at {
        0 => ((0.0, high), (wide, 0.0)),
        1 => ((-wide, 0.0), (0.0, high)),
        2 => ((0.0, -high), (-wide, 0.0)),
        _ => ((wide, 0.0), (0.0, -high)),
    };
    let (start, end) = (Vec2::from(start), Vec2::from(end));
    CubicBez::new(
        corner + start,
        corner + start * (1.0 - HANDLE),
        corner + end * (1.0 - HANDLE),
        corner + end,
    )
}

/// A box with round corners, from the top left one on.
fn rounded(area: Area, sizes: [(f64, f64); 4]) -> BezPath {
    let mut path = BezPath::new();
    for (at, size) in sizes.into_iter().enumerate() {
        let curve = corner(area, size, at);
        match at {
            0 => path.move_to(curve.p0),
            _ => path.line_to(curve.p0),
        }
        path.curve_to(curve.p1, curve.p2, curve.p3);
    }
    path.close_path();
    path
}

/// The outline of dashes or dots along a line.
fn dashed(line: &BezPath, width: f64, style: BorderStyle) -> BezPath {
    let length = line.perimeter(0.1);
    // Only large dots can be seen to be round.
    let round = style == BorderStyle::Dotted && width > 3.0;
    let (dash, gap) = match style {
        BorderStyle::Dotted if round => (0.0, width * 2.0),
        BorderStyle::Dotted => (width, width),
        _ if width >= 3.0 => (width * 2.0, width),
        _ => (width * 3.0, width * 2.0),
    };
    // The gaps are made to fit, so that it ends with a whole dash. A little less, or the last dot could
    // be just after the end.
    let count = ((length - dash) / (dash + gap)).round().max(1.0);
    let gap = ((length - dash) / count - dash - 1e-6).max(0.1);
    let cap = if round { Cap::Round } else { Cap::Butt };
    let stroke = Stroke::new(width).with_caps(cap);
    let stroke_of = stroke.with_dashes(0.0, [dash, gap]);
    kurbo::stroke(line.iter(), &stroke_of, &StrokeOpts::default(), 0.05)
}

/// The images of a page by their number, and what resizes them.
type Book<'a> = (&'a [Loaded], &'a dyn Images);

/// The memory of pages that are done.
pub type Spare = Mutex<Vec<Vec<u8>>>;

/// As many are kept as there could be threads that draw. The others have nothing to draw in anyway.
const MOST_SPARE: usize = 8;

pub fn reuse(spare: &Spare, data: Vec<u8>) {
    let mut spare = spare.lock().unwrap_or_else(PoisonError::into_inner);
    if spare.len() < MOST_SPARE {
        spare.push(data);
    }
}

fn render(
    ops: &[Op],
    book: Book,
    (size, spare): ((u32, u32), &Spare),
    view: Affine,
    white: bool,
) -> Result<Pixels, PaintError> {
    // `MAX_SIDE` fits.
    let (width, height) = (size.0 as u16, size.1 as u16);
    let mut context = RenderContext::new(width, height);
    if white {
        context.set_paint(paint([255; 4]));
        let whole = Area::new(0.0, 0.0, f64::from(width), f64::from(height));
        context.fill_rect(&whole);
    }
    render_ops(&mut context, ops, book, view)?;
    context.flush();
    let ready = spare.lock().unwrap_or_else(PoisonError::into_inner).pop();
    let needs = usize::from(width) * usize::from(height) * 4;
    // `vello_cpu` writes all pixels, and needs a capacity that it can take four bytes at a time from.
    // One that is much larger would never be free again.
    let fits = |data: &Vec<u8>| {
        (needs..=needs * 2).contains(&data.capacity()) && data.capacity().is_multiple_of(4)
    };
    let mut pixmap = match ready.filter(fits) {
        Some(mut data) => {
            data.resize(needs, 0);
            let kind = PixelMetadata {
                may_have_transparency: true,
                alpha_type: ImageAlphaType::AlphaPremultiplied,
            };
            Pixmap::from_parts(data, width, height, kind)
        }
        None => Pixmap::new(width, height),
    };
    context.render(&mut pixmap, &mut Resources::default());
    let data = pixmap.take_rgba8(match white {
        // Nothing can be seen through, so the two are the same.
        true => ImageAlphaType::AlphaPremultiplied,
        false => ImageAlphaType::Alpha,
    });
    Ok(Pixels { data, size })
}

fn paint([r, g, b, a]: [u8; 4]) -> AlphaColor<Srgb> {
    AlphaColor::from_rgba8(r, g, b, a)
}

fn mix(mode: BlendMode) -> Mix {
    match mode {
        BlendMode::Normal => Mix::Normal,
        BlendMode::Multiply => Mix::Multiply,
        BlendMode::Screen => Mix::Screen,
        BlendMode::Overlay => Mix::Overlay,
        BlendMode::Darken => Mix::Darken,
        BlendMode::Lighten => Mix::Lighten,
        BlendMode::ColorDodge => Mix::ColorDodge,
        BlendMode::ColorBurn => Mix::ColorBurn,
        BlendMode::HardLight => Mix::HardLight,
        BlendMode::SoftLight => Mix::SoftLight,
        BlendMode::Difference => Mix::Difference,
        BlendMode::Exclusion => Mix::Exclusion,
        BlendMode::Hue => Mix::Hue,
        BlendMode::Saturation => Mix::Saturation,
        BlendMode::Color => Mix::Color,
        BlendMode::Luminosity => Mix::Luminosity,
    }
}

fn render_ops(
    context: &mut RenderContext,
    ops: &[Op],
    book: Book,
    view: Affine,
) -> Result<(), PaintError> {
    for op in ops {
        if let What::Blend(mode, _) = &op.what {
            context.push_blend_layer(PenikoBlend::new(mix(*mode), Compose::SrcOver));
        }
        // What is drawn as one is only cut off after that.
        let is_one = matches!(
            op.what,
            What::Together(..) | What::Blend(..) | What::Filtered(..)
        );
        for (place, clip) in op.clips.iter() {
            context.set_transform(view * *place);
            let (path, rule) = match clip {
                Clip::Rect(rect) => (Cow::Owned(rect.to_path(0.1)), Fill::NonZero),
                Clip::Path(path, rule) => (Cow::Borrowed(path), *rule),
            };
            context.set_fill_rule(rule);
            match is_one {
                true => context.push_clip_layer(&path),
                false => context.push_clip_path(&path),
            }
            context.set_fill_rule(Fill::NonZero);
        }
        context.set_transform(view * op.place);
        match &op.what {
            What::Fill(area, color) => {
                context.set_paint(paint(*color));
                context.fill_rect(area);
            }
            What::Shape(path, color) => {
                context.set_paint(paint(*color));
                context.fill_path(path);
            }
            What::Tiles(shape, tile, repeat, gradient, xform) => {
                context.push_clip_path(shape);
                let inside = shape.bounding_box();
                render_tiles(
                    context,
                    inside,
                    *tile,
                    *repeat,
                    gradient,
                    *xform,
                    view * op.place,
                )?;
                context.pop_clip();
            }
            What::BgPicture(shape, tile, repeat, idx, part) => {
                let image = &*book.0[*idx].1;
                let image = match part {
                    Some(part) => &Made(cut_out(image, *part)?),
                    None => image,
                };
                context.push_clip_path(shape);
                let inside = shape.bounding_box();
                let image = (image, book.1);
                render_bg_picture(context, inside, *tile, *repeat, image, view * op.place)?;
                context.pop_clip();
            }
            What::BoxShadow {
                outer,
                outer_round,
                inner,
                inner_round,
                blur,
                color,
                inset,
            } => {
                context.set_paint(paint(*color));
                let std_dev = (*blur * 0.5).clamp(0.0, 256.0) as f32;
                if *inset {
                    context.push_clip_layer(&rounded(*outer, *outer_round));
                    let pad = (f64::from(std_dev) * 3.0).clamp(2.0, 512.0);
                    let mut path = rounded(outer.inflate(pad, pad), *outer_round);
                    if inner.width() > 0.0 && inner.height() > 0.0 {
                        path.extend(rounded(*inner, *inner_round).reverse_subpaths());
                    }
                    if std_dev > 0.0 {
                        let filter = Filter::from_primitive(FilterPrimitive::gaussian_blur(
                            std_dev,
                            EdgeMode::default(),
                        ));
                        context.push_filter_layer(filter);
                        context.fill_path(&path);
                        context.pop_layer();
                    } else {
                        context.fill_path(&path);
                    }
                    context.pop_layer();
                } else {
                    let pad = (f64::from(std_dev) * 3.0).clamp(2.0, 512.0);
                    let mut cutout = outer.inflate(pad, pad).to_path(0.1);
                    cutout.extend(rounded(*inner, *inner_round).reverse_subpaths());
                    context.push_clip_layer(&cutout);
                    let uniform = outer_round[0].0;
                    let is_uniform = outer_round
                        .iter()
                        .all(|&(rx, ry)| (rx - uniform).abs() < 0.1 && (ry - uniform).abs() < 0.1);
                    if std_dev > 0.0 && is_uniform {
                        context.fill_blurred_rounded_rect(outer, uniform as f32, std_dev);
                    } else if std_dev > 0.0 {
                        let filter = Filter::from_primitive(FilterPrimitive::gaussian_blur(
                            std_dev,
                            EdgeMode::default(),
                        ));
                        context.push_filter_layer(filter);
                        context.fill_path(&rounded(*outer, *outer_round));
                        context.pop_layer();
                    } else {
                        context.fill_path(&rounded(*outer, *outer_round));
                    }
                    context.pop_layer();
                }
            }
            What::Ring(path, color) => {
                context.set_paint(paint(*color));
                context.set_stroke(Stroke::new(1.0));
                context.stroke_path(path);
            }
            What::Picture(picture) => {
                let rect = area(picture.rect);
                let clip = picture.clip.map_or(rect, area);
                pixmap(
                    context,
                    (&*book.0[picture.image].1, book.1),
                    &mut None,
                    rect,
                    clip,
                    view * op.place,
                )?;
            }
            What::Svg(drawing, rect, clip) => {
                context.push_clip_path(&clip.to_path(0.1));
                let place = Affine::translate(rect.origin().to_vec2());
                drawing.draw(context, book.1, view * op.place * place)?;
                context.pop_clip();
            }
            What::Text(text) => render_text(context, text),
            What::Together(opacity, ops) => {
                context.push_opacity_layer(*opacity as f32);
                render_ops(context, ops, book, view)?;
                context.pop_layer();
            }
            What::Blend(_, ops) => render_ops(context, ops, book, view)?,
            What::Filtered(ops_list, style, ops) => {
                // One that does nothing still keeps what is in it apart from the rest.
                context.push_opacity_layer(1.0);
                let mut pushed = 1;
                // The last one is the first that is pushed, as it is for what the others made.
                for f in ops_list.iter().rev() {
                    match f {
                        FilterOp::Opacity(a) => {
                            context.push_opacity_layer(*a as f32);
                            pushed += 1;
                        }
                        FilterOp::Blur(r) => {
                            let sigma = r.value.max(0.0) as f32;
                            if sigma > 0.0 {
                                context.push_filter_layer(Filter::from_primitive(
                                    FilterPrimitive::gaussian_blur(sigma, EdgeMode::None),
                                ));
                                pushed += 1;
                            }
                        }
                        FilterOp::DropShadow(s) => {
                            let [r, g, b, a] = style.rgba(s.color);
                            let color = vello_cpu::color::AlphaColor::from_rgba8(r, g, b, a);
                            context.push_filter_layer(Filter::from_primitive(
                                FilterPrimitive::DropShadow {
                                    dx: s.x.value as f32,
                                    dy: s.y.value as f32,
                                    std_deviation: (s.blur.value.max(0.0) * 0.5) as f32,
                                    color,
                                    edge_mode: EdgeMode::None,
                                },
                            ));
                            pushed += 1;
                        }
                    }
                }
                render_ops(context, ops, book, view)?;
                for _ in 0..pushed {
                    context.pop_layer();
                }
            }
        }
        for _ in op.clips.iter() {
            match is_one {
                true => context.pop_layer(),
                false => context.pop_clip(),
            }
        }
        if matches!(op.what, What::Blend(..)) {
            context.pop_layer();
        }
    }
    Ok(())
}

/// The part of an image between these shares of its sides, with at least one pixel.
fn cut_out(image: &dyn pixels::Picture, part: Area) -> Result<Pixels, PaintError> {
    let side = |from: f64, to: f64, size: u32| {
        let at = |share: f64| (share * f64::from(size)).round() as u32;
        let from = at(from).min(size - 1);
        from as usize..at(to).clamp(from + 1, size) as usize
    };
    let (width, height) = image.size();
    let across = side(part.x0, part.x1, width);
    let down = side(part.y0, part.y1, height);
    let size = (across.len() as u32, down.len() as u32);
    let pixels = image.pixels().map_err(PaintError::Edit)?.data;
    let rows = pixels.chunks(width as usize * 4).skip(down.start);
    let rows = rows.take(down.len());
    let data = rows.flat_map(|row| &row[across.start * 4..across.end * 4]);
    let data = data.copied().collect();
    Ok(Pixels { data, size })
}

fn render_tiles(
    context: &mut RenderContext,
    inside: Area,
    tile: Area,
    [along, down]: [Option<f64>; 2],
    gradient: &Gradient,
    xform: Affine,
    place: Affine,
) -> Result<(), PaintError> {
    if place.determinant() == 0.0 {
        return Ok(());
    }
    let range = |step: Option<f64>, first: f64, from: f64, to: f64| match step {
        Some(step) => (
            ((from - first) / step).floor(),
            ((to - first) / step).ceil(),
        ),
        None => (0.0, 1.0),
    };
    let (left, right) = range(along, tile.x0, inside.x0, inside.x1);
    let (top, bottom) = range(down, tile.y0, inside.y0, inside.y1);
    let repeats = along.is_some() || down.is_some();
    if (right - left) * (bottom - top) > MAX_TILES {
        return Err(PaintError::Unsupported {
            what: "a gradient that is there so often".into(),
            element: "a background".into(),
        });
    }
    // Each pixel is of one of them, as a part of two would let what is behind them through.
    let [a, b, c, d, ..] = place.as_coeffs();
    let is_straight = (b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0);
    let whole = |area: Area| match is_straight && repeats {
        true => {
            let area = place.transform_rect_bbox(area);
            let area = Area::new(
                area.x0.round(),
                area.y0.round(),
                area.x1.round(),
                area.y1.round(),
            );
            place.inverse().transform_rect_bbox(area)
        }
        false => area,
    };
    if repeats {
        context.set_aliasing_threshold(Some(128));
    }
    context.set_paint(gradient.clone());
    for y in top as i64..bottom as i64 {
        for x in left as i64..right as i64 {
            let by = (
                x as f64 * along.unwrap_or_default(),
                y as f64 * down.unwrap_or_default(),
            );
            context.set_paint_transform(Affine::translate(by) * xform);
            context.fill_rect(&whole(tile + kurbo::Vec2::from(by)));
        }
    }
    context.reset_paint_transform();
    context.set_aliasing_threshold(None);
    Ok(())
}

fn render_bg_picture(
    context: &mut RenderContext,
    inside: Area,
    tile: Area,
    [along, down]: [Option<f64>; 2],
    image: Source,
    place: Affine,
) -> Result<(), PaintError> {
    if place.determinant() == 0.0 {
        return Ok(());
    }
    let range = |step: Option<f64>, first: f64, from: f64, to: f64| match step {
        Some(step) => (
            ((from - first) / step).floor(),
            ((to - first) / step).ceil(),
        ),
        None => (0.0, 1.0),
    };
    let (left, right) = range(along, tile.x0, inside.x0, inside.x1);
    let (top, bottom) = range(down, tile.y0, inside.y0, inside.y1);
    if (right - left) * (bottom - top) > MAX_TILES {
        return Err(PaintError::Unsupported {
            what: "a background image that is there so often".into(),
            element: "a background".into(),
        });
    }
    let mut ready = None;
    for y in top as i64..bottom as i64 {
        for x in left as i64..right as i64 {
            let by = (
                x as f64 * along.unwrap_or_default(),
                y as f64 * down.unwrap_or_default(),
            );
            let rect = tile + kurbo::Vec2::from(by);
            pixmap(context, image, &mut ready, rect, inside, place)?;
        }
    }
    Ok(())
}

/// A wave around `middle`, with a whole one at its start.
fn wave(left: f64, right: f64, middle: f64, thickness: f64) -> BezPath {
    let middle = middle + 0.5;
    let step = (thickness * 2.0 + 0.5).round() + 0.5;
    let far = (thickness * 3.0 + 0.5).round() + 0.5;
    let mut path = BezPath::new();
    path.move_to((left, middle));
    let mut x = left;
    while x < right {
        let half = x + step;
        x = half + step;
        path.curve_to((half, middle + far), (half, middle - far), (x, middle));
    }
    path
}

/// Horizontal intervals of `[left, right]` that do not overlap `path` in the band `[y0, y1]`.
fn ink_spans(
    path: &BezPath,
    (left, right): (f64, f64),
    (y0, y1): (f64, f64),
    pad: f64,
) -> Vec<(f64, f64)> {
    let mut gaps: Vec<(f64, f64)> = Vec::new();
    let (mut start, mut prev) = (Point::ZERO, Point::ZERO);
    let mut segment = |p0: Point, p1: Point| {
        if (p0.y < y0 && p1.y < y0) || (p0.y > y1 && p1.y > y1) {
            return;
        }
        let dy = p1.y - p0.y;
        let (x0, x1) = if dy.abs() < 1e-6 {
            (p0.x.min(p1.x), p0.x.max(p1.x))
        } else {
            let t0 = ((y0 - p0.y) / dy).clamp(0.0, 1.0);
            let t1 = ((y1 - p0.y) / dy).clamp(0.0, 1.0);
            let xa = p0.x + (p1.x - p0.x) * t0;
            let xb = p0.x + (p1.x - p0.x) * t1;
            (xa.min(xb), xa.max(xb))
        };
        gaps.push(((x0 - pad).max(left), (x1 + pad).min(right)));
    };
    kurbo::flatten(path.iter(), 0.25, |el| match el {
        PathEl::MoveTo(p) => {
            start = p;
            prev = p;
        }
        PathEl::LineTo(p) => {
            segment(prev, p);
            prev = p;
        }
        PathEl::ClosePath => {
            segment(prev, start);
            prev = start;
        }
        _ => {}
    });
    if gaps.is_empty() {
        return vec![(left, right)];
    }
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut spans = Vec::new();
    let mut at = left;
    for (g0, g1) in gaps {
        if g0 > at {
            spans.push((at, g0));
        }
        at = at.max(g1);
    }
    if at < right {
        spans.push((at, right));
    }
    spans
}

/// The lines that go through the letters, or those around them.
fn render_lines(context: &mut RenderContext, text: &Text, path: &BezPath, through: bool) {
    let lines = text.lines.iter().filter(|line| line.0.through == through);
    for (line, color) in lines {
        let (left, right) = (text.x, text.x + text.width);
        // The numbers for all of these are those of Chrome.
        let thickness = line.thickness.floor();
        let top = text.baseline + line.top;
        let spans = match line.skip_ink {
            true => ink_spans(
                path,
                (left, right),
                (top, top + thickness.max(1.0)),
                line.thickness.max(1.5),
            ),
            false => vec![(left, right)],
        };
        let rect = |from: f64, to: f64, top: f64| Area::new(from, top, to, top + thickness);
        context.set_paint(paint(*color));
        for (s0, s1) in spans {
            if s1 <= s0 {
                continue;
            }
            match line.style {
                LineStyle::Solid => context.fill_rect(&rect(s0, s1, top)),
                LineStyle::Double => {
                    context.fill_rect(&rect(s0, s1, top));
                    context.fill_rect(&rect(s0, s1, top + line.second));
                }
                style @ (LineStyle::Dotted | LineStyle::Dashed) => {
                    let style = match style {
                        LineStyle::Dotted => BorderStyle::Dotted,
                        _ => BorderStyle::Dashed,
                    };
                    let thickness = line.thickness.round();
                    let middle = (top + line.thickness / 2.0).floor() + thickness % 2.0 / 2.0;
                    // Large dots are round, from their middle.
                    let is_round = style == BorderStyle::Dotted && thickness > 3.0;
                    let inset = if is_round { thickness / 2.0 } else { 0.0 };
                    let mut bez = BezPath::new();
                    bez.move_to((left + inset, middle));
                    bez.line_to(((right - inset).max(left + inset), middle));
                    if line.skip_ink {
                        let clip = Area::new(s0, 0.0, s1, f64::from(u16::MAX));
                        context.push_clip_path(&clip.to_path(0.1));
                    }
                    context.fill_path(&dashed(&bez, thickness, style));
                    if line.skip_ink {
                        context.pop_clip();
                    }
                }
                LineStyle::Wavy => {
                    context
                        .push_clip_path(&Area::new(s0, 0.0, s1, f64::from(u16::MAX)).to_path(0.1));
                    context.set_stroke(Stroke::new(line.thickness));
                    context.stroke_path(&wave(left, right, top + line.second, line.thickness));
                    context.pop_clip();
                }
            }
        }
    }
}

fn render_text(context: &mut RenderContext, text: &Text) {
    if text.style.visibility != Visibility::Visible {
        return;
    }
    let mut path = BezPath::new();
    for &(glyph, x, y) in &text.glyphs {
        text.face
            .outline(glyph, text.size, (x, y), text.stand, &mut path);
    }
    render_lines(context, text, &path, false);
    let is_vertical = text.style.is_vertical();
    for shadow in text.style.text_shadow.iter().rev() {
        let color = text.style.rgba(shadow.color);
        if color[3] == 0 {
            continue;
        }
        let (ox, oy) = if is_vertical {
            match text.style.writing_mode {
                WritingMode::SidewaysLeft => (-shadow.y.value, shadow.x.value),
                _ => (shadow.y.value, -shadow.x.value),
            }
        } else {
            (shadow.x.value, shadow.y.value)
        };
        let shifted = Affine::translate((ox, oy)) * path.clone();
        let std_dev = (shadow.blur.value * 0.5).clamp(0.0, 256.0) as f32;
        context.set_paint(paint(color));
        if std_dev > 0.0 {
            let filter = Filter::from_primitive(FilterPrimitive::gaussian_blur(
                std_dev,
                EdgeMode::default(),
            ));
            context.push_filter_layer(filter);
            context.fill_path(&shifted);
            context.pop_layer();
        } else {
            context.fill_path(&shifted);
        }
    }
    let fill_color = text.style.text_fill_color.unwrap_or(text.style.color);
    let draw_fill = |context: &mut RenderContext| {
        context.set_paint(paint(text.style.rgba(fill_color)));
        context.fill_path(&path);
    };
    let draw_stroke = |context: &mut RenderContext| {
        if text.style.text_stroke_width.value > 0.0 {
            context.set_paint(paint(text.style.rgba(text.style.text_stroke_color)));
            context.set_stroke(Stroke::new(
                text.style.text_stroke_width.value.clamp(0.0, 512.0),
            ));
            context.stroke_path(&path);
        }
    };
    if text.style.paint_order_stroke {
        draw_stroke(context);
        draw_fill(context);
    } else {
        draw_fill(context);
        draw_stroke(context);
    }
    if let Some(thick) = text.face.bolder(text.size) {
        // shortcut: text that can be seen through is darker where the two meet, use a layer if a book
        // has such text in a font without bold letters.
        context.set_paint(paint(text.style.rgba(fill_color)));
        context.set_stroke(Stroke::new(thick));
        context.stroke_path(&path);
    }
    render_lines(context, text, &path, true);
}

/// An image, and what resizes it.
pub type Source<'a> = (&'a dyn pixels::Picture, &'a dyn Images);

/// Draws an image in `rect`, as far as that is in `clip`. `ready` keeps it for the next time that it is
/// drawn as large.
pub fn pixmap(
    context: &mut RenderContext,
    (image, library): Source,
    ready: &mut Option<Arc<Pixmap>>,
    rect: Area,
    clip: Area,
    place: Affine,
) -> Result<(), PaintError> {
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Ok(());
    }
    // `vello_cpu` makes a rough one of a large one, so it only gets the pixels that it has on the page.
    // One that is made larger stays as it is, as a book could ask for a size that fills the memory.
    let [a, b, c, d, ..] = place.as_coeffs();
    let natural = image.size();
    let side = |length: f64, most: u32| (length.round() as u32).clamp(1, most.min(MAX_SIDE));
    let (width, height) = (
        side(rect.width() * a.hypot(b), natural.0),
        side(rect.height() * c.hypot(d), natural.1),
    );
    let same = |ready: &Arc<Pixmap>| {
        (u32::from(ready.width()), u32::from(ready.height())) == (width, height)
    };
    let pixmap = match ready.take().filter(same) {
        Some(ready) => ready,
        None => {
            let mut pixels = image.pixels().map_err(PaintError::Edit)?;
            if pixels.size != (width, height) {
                let resized = library.resize(pixels, (width, height));
                pixels = resized.map_err(PaintError::Edit)?;
            }
            let Pixels { data, size } = pixels;
            if size != (width, height) || data.len() != width as usize * height as usize * 4 {
                let what = "an image did not get the size that it needs";
                return Err(PaintError::Edit(what.into()));
            }
            let kind = PixelMetadata {
                may_have_transparency: true,
                alpha_type: ImageAlphaType::Alpha,
            };
            // `vello_cpu` needs a capacity that it can take four bytes at a time from.
            let data = data.into_boxed_slice().into_vec();
            let made = Pixmap::from_parts(data, width as u16, height as u16, kind);
            Arc::new(made)
        }
    };
    *ready = Some(Arc::clone(&pixmap));

    // One that has its pixels now goes on whole pixels of the page, as in a browser. Anything between
    // them would make it blurry.
    let on_page = place.transform_rect_bbox(rect);
    let (wide, high) = (f64::from(width), f64::from(height));
    let is_upright = b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0;
    let is_exact =
        is_upright && (on_page.width().round(), on_page.height().round()) == (wide, high);
    context.set_paint(Brush {
        image: ImageSource::Pixmap(pixmap),
        sampler: ImageSampler {
            x_extend: Extend::Pad,
            y_extend: Extend::Pad,
            quality: match is_exact {
                true => ImageQuality::Low,
                false => ImageQuality::High,
            },
            alpha: 1.0,
        },
    });
    if is_exact {
        let corner = on_page.origin().round();
        let whole = Area::from_origin_size(corner, (wide, high));
        let shown = match clip.contains_rect(rect) {
            true => whole,
            false => whole.intersect(place.transform_rect_bbox(clip)),
        };
        context.set_transform(Affine::IDENTITY);
        context.set_paint_transform(Affine::translate(corner.to_vec2()));
        context.fill_rect(&shown);
        context.reset_paint_transform();
        context.set_transform(place);
        return Ok(());
    }
    let fit = Affine::translate(rect.origin().to_vec2())
        * Affine::scale_non_uniform(
            rect.width() / f64::from(width),
            rect.height() / f64::from(height),
        );
    context.set_paint_transform(fit);
    context.set_transform(place);
    context.fill_rect(&rect.intersect(clip));
    context.reset_paint_transform();
    Ok(())
}
