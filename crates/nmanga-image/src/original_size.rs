//! Guess the size an upscaled page had before, from `lookup unsize`.

use gambaran::convert::Space;
use mangafilters::deblur::LUMA_WEIGHTS;
use unsize::{Algorithm, Magnitude, Options, SignCounts};

pub use unsize::{Detection, Resolution};

use crate::codec::{Image, ImageError};
use crate::deblur::{filter_input, samples};

/// How a candidate size is scored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scoring {
    /// How many pairs of the spectrum differ in sign.
    Sign,
    /// The same, weighted by how strong they are.
    Magnitude,
}

/// A candidate under a tenth of the page would mean an upscale of more than 10x.
const MIN_SCALE: f64 = 0.1;
/// How much the scale of the width and of the height may differ.
const SCALE_TOLERANCE: f64 = 0.05;

/// The candidate widths and heights of an image, on one thread. Without a `threshold`, the one of
/// the scoring is used.
pub fn detect(
    image: &Image,
    scoring: Scoring,
    range: usize,
    threshold: Option<f32>,
) -> Result<Detection, ImageError> {
    let image = filter_input(image)?;
    let (layout, planes, _) = image.plane_handles()?;
    // The first plane is the Y of YUV, and otherwise the only one.
    let plane = &planes[0];
    let samples = samples(plane)?;
    let white = if plane.float {
        1.0
    } else {
        ((1u32 << layout.depth) - 1) as f32
    };
    let scale = 1.0 / white;
    let color = layout.space == Space::Rgb;
    let luma: Vec<f32> = samples
        .floats()
        .chunks_exact(plane.channels)
        .map(|pixel| {
            if color {
                let [r, g, b] = LUMA_WEIGHTS;
                (pixel[0] * r + pixel[1] * g + pixel[2] * b) * scale
            } else {
                pixel[0] * scale
            }
        })
        .collect();
    let size = (plane.width as usize, plane.height as usize);
    match scoring {
        Scoring::Sign => score(SignCounts, &luma, size, range, threshold),
        Scoring::Magnitude => score(Magnitude, &luma, size, range, threshold),
    }
}

fn score<T: Algorithm + Copy>(
    method: T,
    luma: &[f32],
    (width, height): (usize, usize),
    range: usize,
    threshold: Option<f32>,
) -> Result<Detection, ImageError> {
    let mut options = Options::for_method(method);
    options.range = range;
    options.threads = 1;
    options.threshold = threshold.unwrap_or(options.threshold);
    unsize::detect(luma, width, height, &options)
        .map_err(|error| ImageError::Quality(error.to_string()))
}

/// The best pair of a width and a height that were scaled by about the same, as an upscale keeps
/// the aspect ratio.
pub fn estimate(
    (width, height): (u32, u32),
    detection: &Detection,
) -> Option<(Resolution, Resolution)> {
    let scaled = |candidates: &[Resolution], size: u32| -> Vec<(f64, Resolution)> {
        candidates
            .iter()
            .map(|&found| (found.size as f64 / f64::from(size), found))
            .filter(|(scale, found)| found.confidence >= 0.0 && *scale >= MIN_SCALE)
            .collect()
    };
    let heights = scaled(&detection.heights, height);
    let mut best: Option<(f64, Resolution, Resolution)> = None;
    for (width_scale, width) in scaled(&detection.widths, width) {
        for &(height_scale, height) in &heights {
            let difference = (width_scale - height_scale).abs() / width_scale.max(height_scale);
            if difference > SCALE_TOLERANCE {
                continue;
            }
            let score = (f64::from(width.confidence) + f64::from(height.confidence)) / 2.0;
            if best.is_none_or(|(best, ..)| score > best) {
                best = Some((score, width, height));
            }
        }
    }
    best.map(|(_, width, height)| (width, height))
}

#[cfg(test)]
mod tests {
    use lukisan::png::PngFormat;

    use super::*;
    use crate::codec::open_bytes;
    use crate::codec::tests::page;
    use crate::resize::{ResizeTarget, resize};

    fn found(candidates: &[(usize, f32)]) -> Vec<Resolution> {
        candidates
            .iter()
            .map(|&(size, confidence)| Resolution { size, confidence })
            .collect()
    }

    fn sizes(widths: &[(usize, f32)], heights: &[(usize, f32)]) -> Option<(usize, usize)> {
        let detection = Detection {
            widths: found(widths),
            heights: found(heights),
        };
        estimate((16, 24), &detection).map(|(width, height)| (width.size, height.size))
    }

    #[test]
    fn both_sides_have_to_be_scaled_alike() {
        let widths = [(12, 0.91), (14, 0.62), (16, -1.0)];
        let heights = [(18, 0.87), (20, 0.61), (24, -1.0)];
        assert_eq!(sizes(&widths, &heights), Some((12, 18)));
        // Noise of a page at its own size.
        assert_eq!(
            sizes(&[(6, 0.60), (1, 0.59)], &[(5, 0.63), (2, 0.62)]),
            None
        );
        // Under a tenth of the page.
        assert_eq!(sizes(&[(1, 0.9)], &[(2, 0.9)]), None);
    }

    #[test]
    fn an_upscaled_page_is_recognized() {
        let noise = |x: usize, y: usize, _| {
            let mixed = (x as u32).wrapping_mul(374_761_393) ^ (y as u32).wrapping_mul(668_265_263);
            (mixed.wrapping_mul(1_274_126_177) >> 24) as u8
        };
        let small = open_bytes(page(PngFormat::Gray, (160, 200), noise)).unwrap();
        let big = resize(&small, ResizeTarget::Multiply(1.5), "bicubic").unwrap();
        for scoring in [Scoring::Sign, Scoring::Magnitude] {
            let detection = detect(&big, scoring, 12, None).unwrap();
            let sizes = estimate(big.size(), &detection).map(|(w, h)| (w.size, h.size));
            assert_eq!(sizes, Some((160, 200)), "{scoring:?}");
        }
    }
}
