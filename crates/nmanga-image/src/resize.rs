//! Change the size of an image, from `resizer.py`.

use gambaran::core::pixel::SampleType;

use crate::codec::{Image, ImageError, from_pixels};
use crate::light;

/// The names of the kernels, as gambaran knows them.
pub const KERNELS: [&str; 60] = [
    "bilinear",
    "nearest",
    "cubic",
    "mitchell-netravalli",
    "catmull-rom",
    "hermite",
    "bspline",
    "hann",
    "bicubic",
    "hamming",
    "hanning",
    "ewa-hanning",
    "blackman",
    "ewa-blackman",
    "welch",
    "quadric",
    "ewa-quadric",
    "gaussian",
    "sphinx",
    "bartlett",
    "robidoux",
    "ewa-robidoux",
    "robidoux-sharp",
    "ewa-robidoux-sharp",
    "spline16",
    "spline36",
    "spline64",
    "kaiser",
    "bartlett-hann",
    "box",
    "bohman",
    "lanczos2",
    "lanczos3",
    "lanczos4",
    "lanczos5",
    "lanczos6",
    "lanczos2-jinc",
    "lanczos3-jinc",
    "lanczos4-jinc",
    "lanczos5-jinc",
    "lanczos6-jinc",
    "ewa-lanczos3",
    "ginseng",
    "ewa-ginseng",
    "ewa-lanczos-sharp",
    "ewa-lanczos4-sharpest",
    "ewa-lanczos-soft",
    "haasn-soft",
    "lagrange2",
    "lagrange3",
    "ewa-mitchell-netravalli",
    "ewa-catmull-rom",
    "area",
    "sinc",
    "sincfast",
    "jinc",
    "parzen",
    "cosine",
    "lanczossharp",
    "mks2021",
];

/// How to find the new size. The sides are never less than 1 pixel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResizeTarget {
    /// This size, even if the shape changes.
    Exact { width: u32, height: u32 },
    /// This width, with the height that keeps the shape.
    Width(u32),
    /// This height, with the width that keeps the shape.
    Height(u32),
    /// The largest size that fits and keeps the shape.
    Fit { width: u32, height: u32 },
    /// Both sides times this.
    Multiply(f64),
}

impl ResizeTarget {
    /// The new size of an image that is `width` by `height` now. Parts of a pixel are cut off.
    pub fn size(self, (width, height): (u32, u32)) -> (u32, u32) {
        // Whole numbers, because 49 * (1 / 49) is less than 1 in floating point.
        let scale = |side: u32, to: u32, from: u32| {
            let scaled = u64::from(side) * u64::from(to) / u64::from(from.max(1));
            u32::try_from(scaled).unwrap_or(u32::MAX)
        };
        let (width, height) = match self {
            Self::Exact { width, height } => (width, height),
            Self::Width(to) => (to, scale(height, to, width)),
            Self::Height(to) => (scale(width, to, height), to),
            Self::Fit {
                width: most_width,
                height: most_height,
            } => {
                let high = scale(height, most_width, width);
                if high <= most_height {
                    (most_width, high)
                } else {
                    (scale(width, most_height, height), most_height)
                }
            }
            Self::Multiply(factor) => {
                // What is this close to a whole number is only a rounding error away from it.
                let side = |side: u32| (f64::from(side) * factor + 1e-6) as u32;
                (side(width), side(height))
            }
        };
        (width.max(1), height.max(1))
    }
}

/// Which of the sizes that were given make the [`ResizeTarget`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Exact,
    Height,
    Width,
    Fit,
    Multiply,
}

impl Mode {
    /// The target, or `None` if a size that this mode needs is missing.
    pub fn target(
        self,
        width: Option<u32>,
        height: Option<u32>,
        factor: Option<f64>,
    ) -> Option<ResizeTarget> {
        Some(match self {
            Self::Exact => ResizeTarget::Exact {
                width: width?,
                height: height?,
            },
            Self::Fit => ResizeTarget::Fit {
                width: width?,
                height: height?,
            },
            Self::Width => ResizeTarget::Width(width?),
            Self::Height => ResizeTarget::Height(height?),
            Self::Multiply => ResizeTarget::Multiply(factor?),
        })
    }
}

/// Resize with one of [`KERNELS`]. A gray image that only gets smaller is averaged as light.
pub fn resize(image: &Image, target: ResizeTarget, kernel: &str) -> Result<Image, ImageError> {
    let (width, height) = image.size();
    let to = target.size((width, height));
    let smaller = to.0 <= width && to.1 <= height && to != (width, height);
    let linear = image.mode() == "L" && smaller;
    if linear && let Some(small) = smaller_gray(image, to, kernel)? {
        return Ok(small);
    }
    let options = image.resize_options(kernel, linear)?;
    Ok(image.resize(to, options)?)
}

/// A gray image made smaller in a faster way with the same result. None if there is none for it.
fn smaller_gray(
    image: &Image,
    (width, height): (u32, u32),
    kernel: &str,
) -> Result<Option<Image>, ImageError> {
    // What the file says about its pixels would be lost.
    if image.icc_profile().is_some() || image.exif().is_some() {
        return Ok(None);
    }
    let from = (image.width() as usize, image.height() as usize);
    let to = (width as usize, height as usize);
    let block = (from.0 / to.0, from.1 / to.1);
    let are_blocks = from == (block.0 * to.0, block.1 * to.1) && block.0 * block.1 <= light::MOST;
    let is_mitchell = kernel == "mitchell-netravalli" && to.0 < from.0 && to.1 < from.1;
    if !(kernel == "area" && are_blocks || is_mitchell) {
        return Ok(None);
    }
    let (layout, planes, _) = image.plane_handles()?;
    let plane = &planes[0];
    if plane.bit_depth != 8 || layout.sample != SampleType::Integer || layout.cicp.is_some() {
        return Ok(None);
    }
    let small = if is_mitchell {
        light::mitchell(&plane.data, from, to)
    } else {
        light::blocks(&plane.data, from.0, block)
    };
    from_pixels(small, (width, height)).map(Some)
}

#[cfg(test)]
mod tests {
    use lukisan::png::PngFormat;

    use super::*;
    use crate::codec::open_bytes;
    use crate::codec::tests::page;

    #[test]
    fn new_sizes() {
        let fit = |width, height| ResizeTarget::Fit { width, height };
        let exact = ResizeTarget::Exact {
            width: 8,
            height: 5,
        };
        for (target, from, to) in [
            (exact, (16, 12), (8, 5)),
            (ResizeTarget::Width(8), (16, 12), (8, 6)),
            (ResizeTarget::Height(6), (16, 12), (8, 6)),
            (fit(8, 20), (16, 12), (8, 6)),
            (fit(20, 6), (16, 12), (8, 6)),
            (fit(32, 32), (16, 12), (32, 24)),
            (ResizeTarget::Multiply(0.5), (16, 12), (8, 6)),
            // Each of these loses a pixel in floating point.
            (fit(1, 49), (49, 49), (1, 1)),
            (ResizeTarget::Height(1), (49, 49), (1, 1)),
            (ResizeTarget::Multiply(1.15), (100, 200), (115, 230)),
            // Never nothing.
            (ResizeTarget::Width(1), (1000, 2), (1, 1)),
            (ResizeTarget::Multiply(0.01), (5, 5), (1, 1)),
        ] {
            assert_eq!(target.size(from), to, "{target:?} {from:?}");
        }
    }

    #[test]
    fn every_kernel_works() {
        let data = page(PngFormat::Gray, (16, 12), |x, y, _| (x * 9 + y) as u8);
        let gray = open_bytes(data).unwrap();
        for kernel in KERNELS {
            let small = resize(&gray, ResizeTarget::Width(8), kernel).unwrap();
            assert_eq!((small.mode(), small.size()), ("L", (8, 6)), "{kernel}");
        }
        assert!(resize(&gray, ResizeTarget::Width(8), "cubic-b-spline").is_err());
    }

    #[test]
    fn the_faster_way_gives_the_same() {
        // Black and white at the top, and all shades below.
        let shades = |x: usize, y: usize, _: usize| match y {
            0..24 => u8::from((x * 7 + y * 3) % 5 < 2) * 255,
            _ => (x * 37 + y * 11 + x * y) as u8,
        };
        let image = open_bytes(page(PngFormat::Gray, (60, 48), shades)).unwrap();
        for (kernel, to) in [
            ("area", (30, 24)),
            ("area", (20, 12)),
            ("area", (60, 24)),
            ("area", (1, 1)),
            ("mitchell-netravalli", (30, 24)),
            ("mitchell-netravalli", (59, 47)),
            ("mitchell-netravalli", (7, 11)),
            ("mitchell-netravalli", (1, 1)),
        ] {
            let small = smaller_gray(&image, to, kernel).unwrap().unwrap();
            assert_eq!((small.mode(), small.size()), ("L", to));
            let options = image.resize_options(kernel, true).unwrap();
            let slow = image.resize(to, options).unwrap();
            let (small, slow) = (small.tobytes().unwrap(), slow.tobytes().unwrap());
            for (at, (a, b)) in small.iter().zip(&slow).enumerate() {
                assert!(a.abs_diff(*b) <= 1, "{kernel} {to:?} at {at}: {a} and {b}");
            }
        }
        // One side stays, or a part of a pixel is left over.
        for (kernel, to) in [("mitchell-netravalli", (60, 24)), ("area", (31, 24))] {
            assert!(smaller_gray(&image, to, kernel).unwrap().is_none());
        }
    }

    #[test]
    fn smaller_gray_is_averaged_as_light() {
        // Black and white stripes, which become one gray.
        let stripes = |x: usize, _: usize, _: usize| if x.is_multiple_of(2) { 0 } else { 255 };
        let shade = |format, target| {
            let image = open_bytes(page(format, (16, 12), stripes)).unwrap();
            let image = resize(&image, target, "area").unwrap();
            image.tobytes().unwrap()[0]
        };
        let half = ResizeTarget::Exact {
            width: 8,
            height: 12,
        };
        assert!(shade(PngFormat::Gray, half) > 180);
        assert!((126..=129).contains(&shade(PngFormat::Rgb, half)));
        // Not when a side grows.
        let taller = ResizeTarget::Exact {
            width: 8,
            height: 24,
        };
        assert!((126..=129).contains(&shade(PngFormat::Gray, taller)));
    }
}
