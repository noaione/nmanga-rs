//! Scans with text and shapes on top.
//!
//! `hayro` draws everything with four bytes for each pixel, which are a lot for a scan with 1200 DPI, and
//! most of the time for such a page. So the pixels of the scan are taken as they are, in gray, and `hayro`
//! only draws the rest on them, from a file without the scans.

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, FillRule, Image, ImageData,
    ImageDrawProps, InterpreterCache, InterpreterSettings, Paint, Path, TransparencyGroup,
    interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::kurbo::{Affine, PathEl, Point, Rect, flatten};
use nmanga_image::light::{decoded, encoded};

/// The scan of a page in gray, with white around it. None if it has colors, needs more than turning it a bit,
/// or if something on top is not simply painted over it. One with `is_bilevel` is stored with only two shades,
/// and can be in several parts of the same ink.
pub(super) fn only_scan<'a>(
    page: &'a Page<'a>,
    settings: &InterpreterSettings,
    transform: Affine,
    size: [u16; 2],
    is_bilevel: bool,
) -> Option<Vec<u8>> {
    let visible = Rect::new(0.0, 0.0, f64::from(size[0]), f64::from(size[1]));
    let cache = InterpreterCache::new();
    let mut context = Context::new(transform, visible, &cache, page.xref(), settings.clone());
    let mut found = Below::default();
    interpret_page(page, &mut context, &mut found);
    let is_usable = !found.is_mixed && found.scans.len() == found.images;
    if !is_usable
        || found
            .scans
            .iter()
            .any(|scan| scan.ink != found.scans[0].ink)
    {
        return None;
    }
    let size = size.map(usize::from);
    let mut whole: Option<Vec<u8>> = None;
    for scan in found.scans {
        let is_bilevel = is_bilevel || is_two_tone(&scan.pixels);
        let mut part = turned(&scan.pixels, scan.size, scan.place, size, is_bilevel)?;
        for clip in &scan.clips {
            cut(&mut part, size[0], clip);
        }
        match &mut whole {
            Some(whole) => {
                for (pixel, part) in whole.iter_mut().zip(part) {
                    *pixel = part.min(*pixel);
                }
            }
            None => whole = Some(part),
        }
    }
    whole
}

/// Whether nearly all gray pixels have one of two shades, such as ink and paper. On pages of three books, up to
/// 0.7% of those of a scan in black and white had another one, and 61% or more of a gray one.
pub(super) fn is_two_tone(pixels: &[u8]) -> bool {
    const MOST_OTHERS: usize = 50;
    let is_other = |pixel: &&u8| **pixel != 0 && **pixel != u8::MAX;
    // This is much faster than counting each shade, and enough for most scans.
    if pixels.iter().filter(is_other).count() * MOST_OTHERS < pixels.len() {
        return true;
    }
    let mut counts = [0usize; 256];
    // A prime number does not line up with screentones.
    let some = pixels.iter().step_by(31);
    let total = some.len();
    some.for_each(|&pixel| counts[usize::from(pixel)] += 1);
    counts.sort_unstable();
    (total - counts[255] - counts[254]) * MOST_OTHERS < total
}

struct Scan {
    pixels: Vec<u8>,
    size: [usize; 2],
    /// From its pixels to those of the page.
    place: Affine,
    /// What a stencil is painted with.
    ink: Option<u8>,
    /// Only what is inside all of them can be seen.
    clips: Vec<ClipPath>,
}

#[derive(Default)]
struct Below {
    images: usize,
    /// Those of the images that can be used.
    scans: Vec<Scan>,
    clips: Vec<ClipPath>,
    /// Whether the colors of something depend on what is below it.
    is_mixed: bool,
    /// Whether each open group can be seen through.
    groups: Vec<bool>,
}

impl Below {
    fn blend(&mut self, mode: BlendMode) {
        self.is_mixed |= mode != BlendMode::Normal;
    }
}

impl Device<'_> for Below {
    fn draw_image(&mut self, image: Image<'_, '_>, props: ImageDrawProps<'_>) {
        self.blend(props.blend_mode);
        self.is_mixed |= props.soft_mask.is_some() || self.groups.contains(&true);
        self.images += 1;
        let mut take = |pixels, width, height, (across, down): (f32, f32), ink| {
            let larger = Affine::scale_non_uniform(across.into(), down.into());
            self.scans.push(Scan {
                pixels,
                size: [width as usize, height as usize],
                place: props.transform * larger,
                ink,
                clips: self.clips.clone(),
            });
        };
        match image {
            Image::Stencil(image) => image.with_stencil(
                |mut ink, paint| {
                    let Paint::Color(color) = paint else { return };
                    let [r, g, b, alpha] = color.to_rgba().to_rgba8();
                    if [g, b] != [r; 2] || alpha != u8::MAX {
                        return;
                    }
                    let strength = u16::from(255 - r);
                    for pixel in &mut ink.data {
                        *pixel = 255 - ((u16::from(*pixel) * strength + 127) / 255) as u8;
                    }
                    take(ink.data, ink.width, ink.height, ink.scale_factors, Some(r));
                },
                None,
            ),
            Image::Raster(image) => image.with_rgba(
                |image, alpha| {
                    if let (ImageData::Luma(gray), None) = (image, alpha) {
                        take(gray.data, gray.width, gray.height, gray.scale_factors, None);
                    }
                },
                None,
            ),
        }
    }

    fn draw_path(&mut self, _: &Path, props: DrawProps<'_>, _: &DrawMode) {
        self.blend(props.blend_mode);
    }

    fn draw_glyph_run(&mut self, _: &GlyphRun<'_, '_>, props: DrawProps<'_>, _: &DrawMode) {
        self.blend(props.blend_mode);
    }

    fn push_transparency_group(&mut self, group: TransparencyGroup<'_>) {
        self.blend(group.blend_mode);
        self.groups
            .push(group.opacity < 1.0 || group.soft_mask.is_some());
    }

    fn push_clip_path(&mut self, clip: &ClipPath) {
        self.clips.push(clip.clone());
    }

    fn pop_clip(&mut self) {
        self.clips.pop();
    }

    fn pop_transparency_group(&mut self) {
        self.groups.pop();
    }
}

/// Makes all white whose middle is outside of a clip.
fn cut(page: &mut [u8], across: usize, clip: &ClipPath) {
    let mut lines = Vec::new();
    let (mut start, mut last) = (Point::ZERO, Point::ZERO);
    flatten(clip.path.iter(), 0.1, |element| match element {
        PathEl::MoveTo(point) => {
            // A clip is closed also if that is not said.
            lines.push((last, start));
            (start, last) = (point, point);
        }
        PathEl::LineTo(point) => {
            lines.push((last, point));
            last = point;
        }
        _ => {
            lines.push((last, start));
            last = start;
        }
    });
    lines.push((last, start));
    let mut sides = Vec::new();
    for (y, row) in page.chunks_exact_mut(across).enumerate() {
        let middle = y as f64 + 0.5;
        sides.clear();
        for (from, to) in &lines {
            if (from.y <= middle) != (to.y <= middle) {
                let x = from.x + (middle - from.y) / (to.y - from.y) * (to.x - from.x);
                let first = (x - 0.5).ceil().clamp(0.0, across as f64) as usize;
                sides.push((first, if from.y < to.y { 1 } else { -1 }));
            }
        }
        sides.sort_unstable();
        let (mut winding, mut done) = (0, 0);
        for &(x, way) in &sides {
            let is_inside = match clip.fill {
                FillRule::NonZero => winding != 0,
                FillRule::EvenOdd => winding % 2 != 0,
            };
            if !is_inside {
                row[done..x].fill(u8::MAX);
            }
            winding += way;
            done = x;
        }
        row[done..].fill(u8::MAX);
    }
}

/// The pixels of an image on a white page. Between them their light is mixed. None if they would get smaller,
/// or are turned so far that this is slow.
///
/// With `is_bilevel` the closest pixel is taken instead. New shades would only make lines soft, and the file
/// much larger.
///
/// A page that was scanned a bit crooked is turned by less than a degree. Then more than 50 pixels next to
/// each other come from the same two rows of the image, and those can be mixed at once.
fn turned(
    pixels: &[u8],
    [width, height]: [usize; 2],
    place: Affine,
    [across, down]: [usize; 2],
    is_bilevel: bool,
) -> Option<Vec<u8>> {
    /// Of a mix.
    const ALL: f64 = 256.0;
    // The pixel that this is in is the closest one, and nothing is left to mix. Those next to each other can
    // be copied at once then.
    let (middle, all) = if is_bilevel { (0.0, 0.0) } else { (0.5, ALL) };
    let is_outside = |at: f64, length: usize| {
        if is_bilevel {
            at < 0.0 || at >= length as f64
        } else {
            // A pixel that the image only touches by rounding is not a part of it.
            at < -0.996 || at > length as f64 - 0.004
        }
    };
    let [right_x, right_y, down_x, down_y, start_x, start_y] = place.inverse().as_coeffs();
    // Parts of a scan can have a bit more pixels than the page. Leaving out one of 100 cannot be seen.
    let most = if is_bilevel { 1.01 } else { 1.001 };
    let is_as_large = |step: f64| (0.5..most).contains(&step);
    if !(is_as_large(right_x) && is_as_large(down_y) && right_y.abs().max(down_x.abs()) < 0.1) {
        return None;
    }
    let light = (&decoded(), encoded());
    let mut page = vec![u8::MAX; across * down];
    for (y, row) in page.chunks_exact_mut(across).enumerate() {
        // Of the middle of a pixel, from the middle of the first one in the image.
        let row_middle = y as f64 + 0.5;
        let from_x = right_x * 0.5 + down_x * row_middle + start_x - middle;
        let from_y = right_y * 0.5 + down_y * row_middle + start_y - middle;
        let mut x = 0;
        while x < across {
            let (at_x, at_y) = (from_x + right_x * x as f64, from_y + right_y * x as f64);
            let (left, top) = (at_x.floor(), at_y.floor());
            let (part_x, part_y) = (at_x - left, at_y - top);
            let run = steps(part_x, right_x - 1.0)
                .min(steps(part_y, right_y))
                .min(across - x);
            let out = &mut row[x..x + run];
            x += run;
            let last_y = at_y + right_y * (run - 1) as f64;
            if is_outside(at_y, height) && is_outside(last_y, height) {
                continue;
            }
            let line = |line: f64| {
                let line = line.clamp(0.0, height as f64 - 1.0) as usize;
                &pixels[line * width..][..width]
            };
            let (above, below) = (line(top), line(top + 1.0));
            let mix = |part: f64, step: f64, at: usize| {
                ((part + step * at as f64) * all).round().clamp(0.0, all) as u32
            };
            // Those at the sides have only one neighbour, or none.
            let inside = |at: f64| at.clamp(0.0, run as f64) as usize;
            let first = inside(-left);
            let last = inside(width as f64 - 1.0 - left).max(first);
            for at in (0..first).chain(last..run) {
                if is_outside(at_x + right_x * at as f64, width)
                    || is_outside(at_y + right_y * at as f64, height)
                {
                    continue;
                }
                let column = left + at as f64;
                let side = |column: f64| column.clamp(0.0, width as f64 - 1.0) as usize;
                let (l, r) = (side(column), side(column + 1.0));
                out[at] = mixed(
                    light,
                    [above[l], above[r], below[l], below[r]],
                    mix(part_x, right_x - 1.0, at),
                    mix(part_y, right_y, at),
                );
            }
            if first == last {
                continue;
            }
            let start = (left + first as f64) as usize;
            let count = last - first;
            let out = &mut out[first..last];
            let ends = |part, step| [mix(part, step, first), mix(part, step, last - 1)];
            let (mix_x, mix_y) = (ends(part_x, right_x - 1.0), ends(part_y, right_y));
            let is_still = |[from, to]: [u32; 2]| from == to && (from == 0 || from == 256);
            if is_still(mix_x) && is_still(mix_y) {
                let line = if mix_y[0] == 0 { above } else { below };
                out.copy_from_slice(&line[start + (mix_x[0] / 256) as usize..][..count]);
                continue;
            }
            // Whole numbers are faster. The last 16 bits are less than one of 256 parts.
            let fixed = |value: f64| (value * ALL * 65536.0) as i32;
            let (step_x, step_y) = (fixed(right_x - 1.0), fixed(right_y));
            let first_x = fixed(part_x + (right_x - 1.0) * first as f64) + (1 << 15);
            let first_y = fixed(part_y + right_y * first as f64) + (1 << 15);
            let (above, below) = (&above[start..][..=count], &below[start..][..=count]);
            for at in 0..count {
                let step = at as i32;
                out[at] = mixed(
                    light,
                    [above[at], above[at + 1], below[at], below[at + 1]],
                    ((first_x + step * step_x) >> 16).clamp(0, 256) as u32,
                    ((first_y + step * step_y) >> 16).clamp(0, 256) as u32,
                );
            }
        }
    }
    Some(page)
}

/// How often `step` can be added until this is no longer from 0 to 1.
fn steps(part: f64, step: f64) -> usize {
    if step == 0.0 {
        return usize::MAX;
    }
    let left = if step > 0.0 { 1.0 - part } else { part };
    ((left / step.abs()) as usize).max(1)
}

/// Four pixels as one, with as many of 256 parts from the right and from below.
#[inline(always)]
fn mixed(
    (light, shades): (&[u32; 256], &[u8]),
    [tl, tr, bl, br]: [u8; 4],
    right: u32,
    below: u32,
) -> u8 {
    // Most of a scan is plain black or white.
    if [tr, bl, br] == [tl; 3] {
        return tl;
    }
    let light = |shade: u8| light[usize::from(shade)];
    let row = |l: u8, r: u8| light(l) * (256 - right) + light(r) * right;
    // The most is just below 1 << 32.
    let sum = row(tl, tr) * (256 - below) + row(bl, br) * below + (1 << 15);
    shades[(sum >> 16) as usize]
}

#[cfg(test)]
mod tests {
    use hayro::vello_cpu::kurbo::BezPath;

    use super::*;

    #[test]
    fn pixels_are_copied_or_mixed() {
        let image = [0, 100, 200, 50, 150, 250];
        let on = |place| turned(&image, [3, 2], place, [4, 3], false);
        // A rounding error does not add a row or column.
        for off in [0.0, 1e-9, -1e-9] {
            let page = on(Affine::translate((off, 1.0 + off))).unwrap();
            assert_eq!(page[..4], [255; 4]);
            assert_eq!(page[4..], [0, 100, 200, 255, 50, 150, 250, 255]);
        }
        let page = on(Affine::translate((0.5, 0.5))).unwrap();
        assert_eq!(page[..4], [0, 71, 160, 200]);
        assert_eq!(page[4..8], [34, 96, 186, 227]);
        // Half of the light, and not half of the shades.
        let half = |is_bilevel, off| {
            let place = Affine::translate((off, 0.0));
            turned(&[0, 255], [2, 1], place, [2, 1], is_bilevel).unwrap()
        };
        assert_eq!(half(false, 0.5), [0, 188]);
        // Black and white stay that, and the middle of the first pixel is not on the image in the last one.
        assert_eq!(half(true, 0.4), [0, 255]);
        assert_eq!(half(true, 0.6), [255, 0]);
        assert!(on(Affine::rotate(0.5)).is_none());
        assert!(on(Affine::scale(0.5)).is_none());
        assert!(on(Affine::FLIP_X).is_none());
    }

    #[test]
    fn runs_take_the_same_pixels_as_one_by_one() {
        let (size, page_size) = ([40, 30], [60, 50]);
        // No white, so that a pixel too many at the sides is found.
        let image: Vec<u8> = (0..40 * 30).map(|at| (at * 7 % 251) as u8).collect();
        for turn in -40..=40 {
            let place = Affine::translate((9.3, 9.6)) * Affine::rotate(f64::from(turn) * 0.002);
            let page = turned(&image, size, place, page_size, true).unwrap();
            for (at, &pixel) in page.iter().enumerate() {
                let (x, y) = (at % 60, at / 60);
                let from = place.inverse() * Point::new(x as f64 + 0.5, y as f64 + 0.5);
                let is_inside = (0.0..40.0).contains(&from.x) && (0.0..30.0).contains(&from.y);
                let closest = if is_inside {
                    image[from.y as usize * 40 + from.x as usize]
                } else {
                    u8::MAX
                };
                assert_eq!(pixel, closest, "{x} {y} turned by {turn}");
            }
        }
    }

    #[test]
    fn clips_hide_what_is_outside() {
        let cut_by = |path: &str, fill| {
            let mut page = vec![0; 16];
            let path = BezPath::from_svg(path).unwrap().into();
            cut(&mut page, 4, &ClipPath { path, fill });
            page.chunks(4)
                .map(|row| {
                    row.iter()
                        .map(|&pixel| if pixel == 0 { '#' } else { '.' })
                        .collect()
                })
                .collect::<Vec<String>>()
        };
        let all = FillRule::NonZero;
        assert_eq!(cut_by("M1 1H3V3H1Z", all), ["....", ".##.", ".##.", "...."]);
        // Not closed, and larger than the page.
        assert_eq!(cut_by("M0 -9L0 4L4 4L4 0", all), ["####"; 4]);
        assert_eq!(
            cut_by("M0 0L0 4L4 4", all),
            ["....", "#...", "##..", "###."]
        );
        let ring = "M0 0H4V4H0ZM1 1H3V3H1Z";
        assert_eq!(cut_by(ring, all), ["####"; 4]);
        assert_eq!(
            cut_by(ring, FillRule::EvenOdd),
            ["####", "#..#", "#..#", "####"]
        );
    }
}
