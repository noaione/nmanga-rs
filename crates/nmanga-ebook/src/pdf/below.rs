//! Scans with text and shapes on top.
//!
//! `hayro` draws everything with four bytes for each pixel, which are a lot for a scan with 1200 DPI, and
//! most of the time for such a page. So the pixels of the scan are taken as they are, in gray, and `hayro`
//! only draws the rest on them, from a file without the scans.

use hayro::hayro_interpret::font::GlyphRun;
use hayro::hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageData, ImageDrawProps,
    InterpreterCache, InterpreterSettings, Paint, Path, TransparencyGroup, interpret_page,
};
use hayro::hayro_syntax::page::Page;
use hayro::vello_cpu::kurbo::{Affine, Rect};
use nmanga_image::light::{decoded, encoded};

/// The only image of a page in gray, with white around it. None if it has colors, needs more than turning
/// it a bit, or if something on top is not simply painted over it. One with `is_bilevel` has only two shades.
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
    let Scan {
        pixels,
        size: from,
        place,
    } = found
        .scan
        .filter(|_| found.images == 1 && !found.is_mixed)?;
    turned(&pixels, from, place, size.map(usize::from), is_bilevel)
}

struct Scan {
    pixels: Vec<u8>,
    size: [usize; 2],
    /// From its pixels to those of the page.
    place: Affine,
}

#[derive(Default)]
struct Below {
    images: usize,
    scan: Option<Scan>,
    /// Whether the colors of something depend on what is below it.
    is_mixed: bool,
}

impl Below {
    fn blend(&mut self, mode: BlendMode) {
        self.is_mixed |= mode != BlendMode::Normal;
    }
}

impl Device<'_> for Below {
    fn draw_image(&mut self, image: Image<'_, '_>, props: ImageDrawProps<'_>) {
        self.blend(props.blend_mode);
        self.images += 1;
        if self.images > 1 {
            return;
        }
        let scan = &mut self.scan;
        let mut take = |pixels, width, height, (across, down): (f32, f32)| {
            let larger = Affine::scale_non_uniform(across.into(), down.into());
            *scan = Some(Scan {
                pixels,
                size: [width as usize, height as usize],
                place: props.transform * larger,
            });
        };
        match image {
            Image::Stencil(image) => image.with_stencil(
                |mut ink, paint| {
                    let Paint::Color(color) = paint else { return };
                    let [r, g, b, _] = color.to_rgba().to_rgba8();
                    if [g, b] != [r; 2] {
                        return;
                    }
                    let strength = u16::from(255 - r);
                    for pixel in &mut ink.data {
                        *pixel = 255 - ((u16::from(*pixel) * strength + 127) / 255) as u8;
                    }
                    take(ink.data, ink.width, ink.height, ink.scale_factors);
                },
                None,
            ),
            Image::Raster(image) => image.with_rgba(
                |image, alpha| {
                    if let (ImageData::Luma(gray), None) = (image, alpha) {
                        take(gray.data, gray.width, gray.height, gray.scale_factors);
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
    }

    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}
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
    let closest = |part: u32| {
        if is_bilevel {
            (part + 128) / 256 * 256
        } else {
            part
        }
    };
    // A pixel that the image only touches by rounding is not a part of it.
    let is_outside = |at: f64, length: usize| at < -0.996 || at > length as f64 - 0.004;
    let [right_x, right_y, down_x, down_y, start_x, start_y] = place.inverse().as_coeffs();
    let is_as_large = |step: f64| (0.5..1.001).contains(&step);
    if !(is_as_large(right_x) && is_as_large(down_y) && right_y.abs().max(down_x.abs()) < 0.1) {
        return None;
    }
    let light = (&decoded(), encoded());
    let mut page = vec![u8::MAX; across * down];
    for (y, row) in page.chunks_exact_mut(across).enumerate() {
        // Of the middle of a pixel, from the middle of the first one in the image.
        let middle = y as f64 + 0.5;
        let from_x = right_x * 0.5 + down_x * middle + start_x - 0.5;
        let from_y = right_y * 0.5 + down_y * middle + start_y - 0.5;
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
            if is_outside(at_y, height) && is_outside(at_y + right_y * run as f64, height) {
                continue;
            }
            let line = |line: f64| {
                let line = line.clamp(0.0, height as f64 - 1.0) as usize;
                &pixels[line * width..][..width]
            };
            let (above, below) = (line(top), line(top + 1.0));
            let mix = |part: f64, step: f64, at: usize| {
                ((part + step * at as f64) * ALL).round().clamp(0.0, ALL) as u32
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
                    closest(mix(part_x, right_x - 1.0, at)),
                    closest(mix(part_y, right_y, at)),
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
                    closest(((first_x + step * step_x) >> 16).clamp(0, 256) as u32),
                    closest(((first_y + step * step_y) >> 16).clamp(0, 256) as u32),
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
        // Black and white stay that.
        assert_eq!(half(true, 0.4), [0, 255]);
        assert_eq!(half(true, 0.6), [0, 0]);
        assert!(on(Affine::rotate(0.5)).is_none());
        assert!(on(Affine::scale(0.5)).is_none());
        assert!(on(Affine::FLIP_X).is_none());
    }
}
