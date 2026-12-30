//! Draws an SVG: `usvg` makes it simple, and this puts the paths and images that are left on a page.

use std::fmt::Write;
use std::sync::{Arc, Mutex, PoisonError};

use nmanga_image::codec;
use usvg::tiny_skia_path::PathSegment;
use usvg::{BlendMode, Group, ImageKind, Node, Options, Paint, Resolvers, Transform, Tree};
use vello_cpu::color::{AlphaColor, Srgb};
use vello_cpu::kurbo::{Affine, BezPath, Cap, Join, Rect, Shape, Stroke};
use vello_cpu::peniko::{
    ColorStop, Compose, Extend, Fill, Gradient, ImageQuality, ImageSampler,
    InterpolationAlphaSpace, Mix,
};
use vello_cpu::{Image as Brush, ImageSource, Mask, Pixmap, RenderContext, Resources};

use crate::doc::{Document, Kind};
use crate::paint::pixmap;
use crate::{Files, PaintError, open};

/// How deep an SVG can have others as images.
const MAX_NESTED: usize = 4;

/// How large the tile of a pattern can be, in pixels.
const MAX_TILE: f64 = 4096.0;

/// An SVG as text, with a size that fits where it is.
pub struct Svg {
    text: String,
    /// The rules of the document that it is in.
    css: String,
    /// What its links start from.
    base: String,
}

impl Svg {
    /// The `svg` at `node`, drawn `width` by `height` large.
    pub fn new(
        document: &Document,
        node: usize,
        (width, height): (f64, f64),
        css: &str,
        base: &str,
    ) -> Result<Self, PaintError> {
        let mut text = String::new();
        write_node(document, node, Some((width, height)), &mut text)?;
        Ok(Self {
            text,
            css: css.to_owned(),
            base: base.to_owned(),
        })
    }

    /// Draws it with its corner at the start of `place`.
    pub fn draw(
        &self,
        context: &mut RenderContext,
        files: &Files,
        place: Affine,
    ) -> Result<(), PaintError> {
        let tree = read(&self.text, &self.css, &self.base, files, 0)?;
        group(context, tree.root(), place)
    }
}

/// Without this, `usvg` would leave the text out and nobody would know.
fn is_undrawn(name: &str) -> bool {
    matches!(name, "foreignObject" | "text")
}

fn write_node(
    document: &Document,
    node: usize,
    size: Option<(f64, f64)>,
    out: &mut String,
) -> Result<(), PaintError> {
    let element = match &document.nodes[node].kind {
        Kind::Element(element) => element,
        Kind::Text(text) => {
            out.push_str(&quick_xml::escape::escape(text.as_str()));
            return Ok(());
        }
    };
    if is_undrawn(&element.name) {
        return Err(PaintError::Unsupported {
            what: "text in an SVG".into(),
            element: document.tag(node),
        });
    }
    let _ = write!(out, "<{}", element.name);
    if let Some((width, height)) = size {
        let _ = write!(
            out,
            " xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\""
        );
    }
    for (name, value) in &element.attributes {
        // The size is that of its box, and nothing with another prefix changes how it looks.
        let name = match name.as_str() {
            "width" | "height" if size.is_some() => continue,
            "xmlns" => continue,
            "xlink:href" if element.get("href").is_none() => "href",
            "xml:space" => "xml:space",
            name if name.contains(':') => continue,
            name => name,
        };
        let value = quick_xml::escape::escape(value.as_str());
        let _ = write!(out, " {name}=\"{value}\"");
    }
    out.push('>');
    for &child in &document.nodes[node].children {
        write_node(document, child, None, out)?;
    }
    let _ = write!(out, "</{}>", element.name);
    Ok(())
}

fn read(
    text: &str,
    css: &str,
    base: &str,
    files: &Files,
    depth: usize,
) -> Result<Tree, PaintError> {
    // `usvg` leaves out an image that it cannot read, which a page has to say.
    let problem: Mutex<Option<PaintError>> = Mutex::new(None);
    let say = |error| {
        let mut problem = problem.lock().unwrap_or_else(PoisonError::into_inner);
        problem.get_or_insert(error);
    };
    // Not the ones that `usvg` has, as those read files of the computer.
    let mut resolvers = Resolvers::default();
    resolvers.image_href.resolve_string = Box::new(|link, _, _| {
        image(link, base, files, depth).map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    resolvers.image_href.resolve_data = Box::new(|kind, data, _, _| {
        let found = match kind {
            "image/svg+xml" => nested(&data, base, files, depth),
            _ => raster(&data, "a `data:` link"),
        };
        found.map_or_else(
            |error| {
                say(error);
                None
            },
            Some,
        )
    });
    let options = Options {
        style_sheet: (!css.is_empty()).then(|| css.to_owned()),
        ..Options::default()
    };
    let tree = Tree::from_str(text, &options, &resolvers);
    drop(resolvers);
    if let Some(problem) = problem.into_inner().unwrap_or_else(PoisonError::into_inner) {
        return Err(problem);
    }
    tree.map_err(|error| PaintError::Svg(error.to_string()))
}

fn image(link: &str, base: &str, files: &Files, depth: usize) -> Result<ImageKind, PaintError> {
    let missing = || PaintError::File(format!("the image {link} cannot be read"));
    let file = open(files, base, link).ok_or_else(missing)?;
    match is_svg(&file.data) {
        true => nested(&file.data, &file.path, files, depth),
        false => raster(&file.data, &file.path),
    }
}

/// `usvg` wants one of its formats, and only a PNG keeps the pixels of all that `nmanga-image` reads.
fn raster(data: &[u8], path: &str) -> Result<ImageKind, PaintError> {
    let png = codec::open_bytes(data.to_vec()).and_then(|image| codec::encode_png_fast(&image));
    let png = png.map_err(|error| PaintError::Image {
        path: path.to_owned(),
        error,
    })?;
    Ok(ImageKind::PNG(Arc::new(png)))
}

fn nested(data: &[u8], base: &str, files: &Files, depth: usize) -> Result<ImageKind, PaintError> {
    if depth >= MAX_NESTED {
        return Err(PaintError::Svg(format!(
            "{base} has too many in each other"
        )));
    }
    let document = Document::read(&String::from_utf8_lossy(data))?;
    let (width, height) = size_of(&document);
    let mut text = String::new();
    write_node(&document, 0, Some((width, height)), &mut text)?;
    read(&text, "", base, files, depth + 1).map(ImageKind::SVG)
}

/// Whether a file is an SVG and not an image with pixels.
pub fn is_svg(data: &[u8]) -> bool {
    let data = data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data);
    data.trim_ascii_start().starts_with(b"<")
}

/// The size of a document that is an `svg`, as a browser has it where nothing else gives one.
pub fn size_of(document: &Document) -> (f64, f64) {
    let (width, height, ratio) = natural(document);
    match (width, height, ratio) {
        (Some(width), Some(height), _) => (width, height),
        (Some(width), None, Some(ratio)) => (width, width / ratio),
        (None, Some(height), Some(ratio)) => (height * ratio, height),
        (None, None, Some(ratio)) => (300.0, 300.0 / ratio),
        (width, height, None) => (width.unwrap_or(300.0), height.unwrap_or(150.0)),
    }
}

/// The width and height that an `svg` says it has, and their ratio.
pub fn natural(document: &Document) -> (Option<f64>, Option<f64>, Option<f64>) {
    let Some(root) = document.element(0) else {
        return (None, None, None);
    };
    let side = |name: &str| {
        let text = root.get(name)?.trim();
        let number = |text: &str| text.trim().parse::<f64>().ok();
        let units = [
            ("px", 1.0),
            ("pt", 96.0 / 72.0),
            ("in", 96.0),
            ("cm", 96.0 / 2.54),
            ("mm", 96.0 / 25.4),
        ];
        let found = units
            .iter()
            .find_map(|(unit, times)| Some(number(text.strip_suffix(unit)?)? * times));
        let found = found.or_else(|| number(text));
        found.filter(|side| side.is_finite() && *side > 0.0)
    };
    let (width, height) = (side("width"), side("height"));
    let view = crate::layout::view_box(root.get("viewBox"));
    let ratio = view.map(|[_, _, width, height]| width / height);
    let own = width.zip(height).map(|(width, height)| width / height);
    (width, height, own.or(ratio))
}

fn affine(transform: Transform) -> Affine {
    let all = [
        transform.sx,
        transform.ky,
        transform.kx,
        transform.sy,
        transform.tx,
        transform.ty,
    ];
    Affine::new(all.map(f64::from))
}

fn group(context: &mut RenderContext, found: &Group, place: Affine) -> Result<(), PaintError> {
    if !found.filters().is_empty() {
        return Err(PaintError::Unsupported {
            what: "a `filter`".into(),
            element: "an SVG".into(),
        });
    }
    let place = place * affine(found.transform());
    let mut layers = 0;
    if let Some(clip) = found.clip_path() {
        context.push_mask_layer(clip_mask(context, clip, place)?);
        layers += 1;
    }
    if let Some(found) = found.mask() {
        context.push_mask_layer(mask(context, found, place)?);
        layers += 1;
    }
    let opacity = found.opacity().get();
    let blend = blend(found.blend_mode());
    if found.should_isolate() {
        let opacity = (opacity < 1.0).then_some(opacity);
        context.push_layer(None, blend, opacity, None, None);
        layers += 1;
    }
    for child in found.children() {
        match child {
            Node::Group(child) => group(context, child, place)?,
            Node::Path(child) => path(context, child, place)?,
            Node::Image(child) if child.is_visible() => image_node(context, child, place)?,
            // There is none, as `write_node` does not let one through.
            Node::Image(_) | Node::Text(_) => {}
        }
    }
    for _ in 0..layers {
        context.pop_layer();
    }
    Ok(())
}

/// Draws on a page of its own with the same size.
fn apart(
    context: &RenderContext,
    draw: impl FnOnce(&mut RenderContext) -> Result<(), PaintError>,
) -> Result<Pixmap, PaintError> {
    let (width, height) = (context.width(), context.height());
    let mut inner = RenderContext::new(width, height);
    draw(&mut inner)?;
    inner.flush();
    let mut pixels = Pixmap::new(width, height);
    inner.render(&mut pixels, &mut Resources::default());
    Ok(pixels)
}

fn clip_mask(
    context: &RenderContext,
    clip: &usvg::ClipPath,
    place: Affine,
) -> Result<Mask, PaintError> {
    let place = place * affine(clip.transform());
    let pixels = apart(context, |inner| {
        let around = clip.clip_path();
        if let Some(around) = around {
            let around = clip_mask(inner, around, place)?;
            inner.push_mask_layer(around);
        }
        group(inner, clip.root(), place)?;
        if around.is_some() {
            inner.pop_layer();
        }
        Ok(())
    })?;
    Ok(Mask::new_alpha(&pixels))
}

fn mask(context: &RenderContext, found: &usvg::Mask, place: Affine) -> Result<Mask, PaintError> {
    let pixels = apart(context, |inner| {
        let around = found.mask();
        if let Some(around) = around {
            let around = mask(inner, around, place)?;
            inner.push_mask_layer(around);
        }
        let area = found.rect();
        let area = Rect::new(
            f64::from(area.left()),
            f64::from(area.top()),
            f64::from(area.right()),
            f64::from(area.bottom()),
        );
        inner.set_transform(place);
        inner.push_clip_path(&area.to_path(0.1));
        group(inner, found.root(), place)?;
        inner.pop_clip();
        if around.is_some() {
            inner.pop_layer();
        }
        Ok(())
    })?;
    Ok(match found.kind() {
        usvg::MaskType::Luminance => Mask::new_luminance(&pixels),
        usvg::MaskType::Alpha => Mask::new_alpha(&pixels),
    })
}

fn blend(mode: BlendMode) -> Option<vello_cpu::peniko::BlendMode> {
    let mix = match mode {
        BlendMode::Normal => return None,
        BlendMode::PlusLighter => return Some(Compose::PlusLighter.into()),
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
    };
    Some(mix.into())
}

fn path(context: &mut RenderContext, found: &usvg::Path, place: Affine) -> Result<(), PaintError> {
    if !found.is_visible() {
        return Ok(());
    }
    let mut outline = BezPath::new();
    let point = |point: usvg::tiny_skia_path::Point| (f64::from(point.x), f64::from(point.y));
    for segment in found.data().segments() {
        match segment {
            PathSegment::MoveTo(to) => outline.move_to(point(to)),
            PathSegment::LineTo(to) => outline.line_to(point(to)),
            PathSegment::QuadTo(a, to) => outline.quad_to(point(a), point(to)),
            PathSegment::CubicTo(a, b, to) => outline.curve_to(point(a), point(b), point(to)),
            PathSegment::Close => outline.close_path(),
        }
    }
    let fill = |context: &mut RenderContext| -> Result<(), PaintError> {
        let Some(fill) = found.fill() else {
            return Ok(());
        };
        set_paint(context, fill.paint(), fill.opacity().get(), place)?;
        context.set_fill_rule(match fill.rule() {
            usvg::FillRule::NonZero => Fill::NonZero,
            usvg::FillRule::EvenOdd => Fill::EvenOdd,
        });
        context.fill_path(&outline);
        context.set_fill_rule(Fill::NonZero);
        context.reset_paint_transform();
        Ok(())
    };
    let stroke = |context: &mut RenderContext| -> Result<(), PaintError> {
        let Some(stroke) = found.stroke() else {
            return Ok(());
        };
        set_paint(context, stroke.paint(), stroke.opacity().get(), place)?;
        let mut line = Stroke::new(f64::from(stroke.width().get()))
            .with_miter_limit(f64::from(stroke.miterlimit().get()))
            .with_caps(match stroke.linecap() {
                usvg::LineCap::Butt => Cap::Butt,
                usvg::LineCap::Round => Cap::Round,
                usvg::LineCap::Square => Cap::Square,
            })
            .with_join(match stroke.linejoin() {
                usvg::LineJoin::Miter | usvg::LineJoin::MiterClip => Join::Miter,
                usvg::LineJoin::Round => Join::Round,
                usvg::LineJoin::Bevel => Join::Bevel,
            });
        if let Some(dashes) = stroke.dasharray() {
            let dashes = dashes.iter().copied().map(f64::from);
            line = line.with_dashes(f64::from(stroke.dashoffset()), dashes);
        }
        context.set_stroke(line);
        context.stroke_path(&outline);
        context.reset_paint_transform();
        Ok(())
    };
    context.set_transform(place);
    match found.paint_order() {
        usvg::PaintOrder::FillAndStroke => fill(context).and_then(|()| stroke(context)),
        usvg::PaintOrder::StrokeAndFill => stroke(context).and_then(|()| fill(context)),
    }
}

fn set_paint(
    context: &mut RenderContext,
    paint: &Paint,
    opacity: f32,
    place: Affine,
) -> Result<(), PaintError> {
    let color = |color: usvg::Color, opacity: f32| {
        AlphaColor::<Srgb>::from_rgb8(color.red, color.green, color.blue).with_alpha(opacity)
    };
    let stops = |stops: &[usvg::Stop]| -> Vec<ColorStop> {
        let all = stops.iter().map(|stop| {
            let shade = color(stop.color(), stop.opacity().get() * opacity);
            ColorStop::from((stop.offset().get(), shade))
        });
        all.collect()
    };
    let extend = |method: usvg::SpreadMethod| match method {
        usvg::SpreadMethod::Pad => Extend::Pad,
        usvg::SpreadMethod::Reflect => Extend::Reflect,
        usvg::SpreadMethod::Repeat => Extend::Repeat,
    };
    match paint {
        Paint::Color(found) => context.set_paint(color(*found, opacity)),
        Paint::LinearGradient(found) => {
            let start = (f64::from(found.x1()), f64::from(found.y1()));
            let end = (f64::from(found.x2()), f64::from(found.y2()));
            let gradient = Gradient::new_linear(start, end)
                .with_extend(extend(found.spread_method()))
                .with_interpolation_alpha_space(InterpolationAlphaSpace::Unpremultiplied)
                .with_stops(&*stops(found.stops()));
            context.set_paint(gradient);
            context.set_paint_transform(affine(found.transform()));
        }
        Paint::RadialGradient(found) => {
            let start = (f64::from(found.fx()), f64::from(found.fy()));
            let end = (f64::from(found.cx()), f64::from(found.cy()));
            let (inner, outer) = (found.fr().get(), found.r().get());
            let gradient = Gradient::new_two_point_radial(start, inner, end, outer)
                .with_extend(extend(found.spread_method()))
                .with_interpolation_alpha_space(InterpolationAlphaSpace::Unpremultiplied)
                .with_stops(&*stops(found.stops()));
            context.set_paint(gradient);
            context.set_paint_transform(affine(found.transform()));
        }
        Paint::Pattern(found) => {
            let own = affine(found.transform());
            let rect = found.rect();
            let (x, y) = (f64::from(rect.x()), f64::from(rect.y()));
            let (wide, high) = (f64::from(rect.width()), f64::from(rect.height()));
            // With as many pixels as it has on the page.
            let times = (place * own).determinant().abs().sqrt();
            let side = |side: f64| (side * times).ceil().clamp(1.0, MAX_TILE);
            let (width, height) = (side(wide), side(high));
            let to_tile = Affine::scale_non_uniform(width / wide, height / high)
                * Affine::translate((-x, -y));
            let mut tile = RenderContext::new(width as u16, height as u16);
            group(&mut tile, found.root(), to_tile)?;
            tile.flush();
            let mut pixels = Pixmap::new(width as u16, height as u16);
            tile.render(&mut pixels, &mut Resources::default());
            context.set_paint(Brush {
                image: ImageSource::Pixmap(Arc::new(pixels)),
                sampler: ImageSampler {
                    x_extend: Extend::Repeat,
                    y_extend: Extend::Repeat,
                    quality: ImageQuality::Medium,
                    alpha: opacity,
                },
            });
            context.set_paint_transform(own * to_tile.inverse());
        }
    }
    Ok(())
}

fn image_node(
    context: &mut RenderContext,
    found: &usvg::Image,
    place: Affine,
) -> Result<(), PaintError> {
    let data = match found.kind() {
        ImageKind::SVG(tree) => return group(context, tree.root(), place),
        ImageKind::JPEG(data)
        | ImageKind::PNG(data)
        | ImageKind::GIF(data)
        | ImageKind::WEBP(data) => data,
    };
    let image = codec::open_bytes(data.to_vec()).map_err(PaintError::Edit)?;
    let size = found.size();
    let rect = Rect::new(0.0, 0.0, size.width().into(), size.height().into());
    pixmap(context, &image, rect, rect, place)
}
