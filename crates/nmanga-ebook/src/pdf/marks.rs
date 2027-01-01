//! Whether text and shapes on top of a scan can be seen.
//!
//! Files for a printer often have crop marks and the name of the file around the page, and those are
//! drawn last. They say nothing about how many pixels the page needs. The content alone does not tell
//! how wide text is, so `hayro` follows it, without drawing anything.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use hayro::hayro_interpret::font::{Glyph, GlyphRun};
use hayro::hayro_interpret::{
    ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps, InterpreterCache,
    InterpreterSettings, InterpreterWarning, Path, RenderContent, TransparencyGroup,
    interpret_page,
};
use hayro::hayro_syntax::object::ObjectIdentifier;
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape};

/// Whether anything but images can be seen on top of the image `cover`, in this part of the page. If that
/// is not sure, it can.
pub(super) fn has_marks(page: &Page<'_>, cover: ObjectIdentifier, visible: super::Rect) -> bool {
    let is_unsure = Arc::new(AtomicBool::new(false));
    let unsure = Arc::clone(&is_unsure);
    let settings = InterpreterSettings {
        render_content: RenderContent::PAGE,
        warning_sink: Arc::new(move |warning| {
            if matches!(warning, InterpreterWarning::UnsupportedFont) {
                unsure.store(true, Ordering::Relaxed);
            }
        }),
        ..InterpreterSettings::default()
    };
    let [x0, y0, x1, y1] = visible;
    let visible = Rect::new(x0, y0, x1, y1);
    let cache = InterpreterCache::new();
    let mut context = Context::new(Affine::IDENTITY, visible, &cache, page.xref(), settings);
    let mut marks = Marks {
        cover,
        clips: vec![visible],
        is_covered: false,
        is_seen: false,
    };
    interpret_page(page, &mut context, &mut marks);
    marks.is_seen || !marks.is_covered || is_unsure.load(Ordering::Relaxed)
}

struct Marks {
    cover: ObjectIdentifier,
    /// The boxes around what can still be seen. The first is the page.
    clips: Vec<Rect>,
    /// Whether the image came already.
    is_covered: bool,
    is_seen: bool,
}

impl Marks {
    /// Each part of a path counts for itself, as all crop marks together are around the page.
    fn see(&mut self, path: &BezPath, place: Affine, mode: &DrawMode) {
        if self.is_seen {
            return;
        }
        let wider = match mode {
            DrawMode::Invisible => return,
            DrawMode::Fill(_) => 0.0,
            DrawMode::Stroke(line) => {
                let [a, b, c, d, ..] = place.as_coeffs();
                // The tip of a corner is what goes furthest from a line.
                let furthest = f64::from(line.miter_limit).max(2.0) / 2.0;
                f64::from(line.line_width) * a.hypot(b).max(c.hypot(d)) * furthest
            }
        };
        let Some(&clip) = self.clips.last() else {
            return;
        };
        if clip.area() == 0.0 {
            return;
        }
        let parts = path.elements();
        self.is_seen = parts
            .chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)))
            .filter(|part| part.len() > 1)
            .filter_map(around)
            .any(|part| {
                let part = place.transform_rect_bbox(part).inflate(wider, wider);
                let is_outside = part.x1 <= clip.x0
                    || part.x0 >= clip.x1
                    || part.y1 <= clip.y0
                    || part.y0 >= clip.y1;
                // Also for numbers that are none, which are not outside of anything.
                !is_outside || !part.is_finite()
            });
    }
}

/// The box around the points of a path, which also has its curves in it.
fn around(path: &[PathEl]) -> Option<Rect> {
    let points = path.iter().flat_map(|element| -> [Option<Point>; 3] {
        match *element {
            PathEl::MoveTo(a) | PathEl::LineTo(a) => [Some(a), None, None],
            PathEl::QuadTo(a, b) => [Some(a), Some(b), None],
            PathEl::CurveTo(a, b, c) => [Some(a), Some(b), Some(c)],
            PathEl::ClosePath => [None; 3],
        }
    });
    let boxes = points
        .flatten()
        .map(|point| Rect::from_points(point, point));
    boxes.reduce(|all, point| all.union(point))
}

impl<'a> Device<'a> for Marks {
    fn draw_image(&mut self, image: Image<'a, '_>, _: ImageDrawProps<'a>) {
        if let Image::Raster(image) = image
            && image.stream().obj_id() == Some(self.cover)
        {
            self.is_covered = true;
            self.is_seen = false;
        }
    }

    fn draw_path(&mut self, path: &Path, props: DrawProps<'a>, mode: &DrawMode) {
        self.see(path, props.transform, mode);
    }

    fn draw_glyph_run(&mut self, run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, mode: &DrawMode) {
        if matches!(mode, DrawMode::Invisible) {
            return;
        }
        for glyph in run.glyphs() {
            match &**glyph {
                Glyph::Outline(outline) => {
                    let place = props.transform * glyph.transform();
                    self.see(&outline.outline(), place, mode);
                }
                // These are drawings of their own.
                Glyph::Type3(drawing) => {
                    drawing.interpret(self, props.transform, glyph.transform(), &props.paint);
                }
            }
        }
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        let last = self.clips.last().copied().unwrap_or_default();
        self.clips.push(last.intersect(clip.path.bounding_box()));
    }

    fn pop_clip(&mut self) {
        // The page stays.
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }

    fn push_transparency_group(&mut self, _: TransparencyGroup<'a>) {}
    fn pop_transparency_group(&mut self) {}
}
