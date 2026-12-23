//! Restore the sharpness of a page with the filter of `goresan.deblur`.

use gambaran::convert::{Space, Target};
use gambaran::core::pixel::SampleType;
use gambaran::core::raster::Raster;
use gambaran::{Profile, Samples};
use mangafilters::deblur::{LUMA_WEIGHTS, Quantisation, SampleFormat, Workspace};

pub use mangafilters::deblur::{MAX_ITERATIONS, Method, Params};

use crate::codec::{Image, ImageError};

fn failed(error: impl std::fmt::Display) -> ImageError {
    ImageError::Edit(error.to_string())
}

pub(crate) fn to_srgb(image: &Image) -> Result<Image, ImageError> {
    // Lab means the same without a profile, but has to be named.
    let lab = image.layout().space == Space::Lab && image.icc_profile().is_none();
    let input = lab.then(|| Profile::builtin("lab")).transpose();
    let input = input.map_err(failed)?;
    let srgb = Profile::builtin("srgb").map_err(failed)?;
    image
        .icc_transform(&srgb, input.as_ref(), Default::default())
        .map_err(failed)
}

/// The page as the filters of goresan take it: gray, RGB, Lab or full range YUV, with any alpha.
pub(crate) fn filter_input(image: &Image) -> Result<Image, ImageError> {
    let layout = image.layout();
    let rgb = Target {
        space: Some(Space::Rgb),
        alpha: Some(layout.alpha),
        ..Target::default()
    };
    Ok(match layout.space {
        Space::Palette => image.convert(Target::default())?,
        Space::Cmyk if image.icc_profile().is_none() => image.convert(rgb)?,
        Space::Cmyk | Space::Xyz => to_srgb(image)?,
        Space::Yuv => match image.cicp()? {
            // The planes of the identity and YCgCo matrices are not lightness and color.
            Some(cicp) if matches!(cicp.matrix, 0 | 8) => image.convert(rgb)?,
            // The filters work on the whole code range.
            Some(cicp) if !cicp.full_range => image.convert(Target {
                space: Some(Space::Yuv),
                full_range: Some(true),
                ..rgb
            })?,
            _ => image.clone(),
        },
        _ => image.clone(),
    })
}

/// The numbers of a plane, which are stored as bytes.
pub(crate) fn samples(plane: &Raster) -> Result<Samples, ImageError> {
    if plane.signed || (!plane.float && plane.bit_depth > 16) {
        return Err(failed("the filters cannot take this kind of samples"));
    }
    let data = &plane.data;
    Ok(if plane.float {
        let (floats, _) = data.as_chunks();
        Samples::F32(floats.iter().copied().map(f32::from_ne_bytes).collect())
    } else if plane.bit_depth > 8 {
        let (words, _) = data.as_chunks();
        Samples::U16(words.iter().copied().map(u16::from_ne_bytes).collect())
    } else {
        Samples::U8(data.clone())
    })
}

/// Sharpen the lightness of an image. Color keeps the difference between its channels, and alpha
/// stays as it is. Lab comes back in sRGB, as PNG cannot hold it.
pub fn deblur(image: &Image, params: &Params) -> Result<Image, ImageError> {
    let image = filter_input(image)?;
    let (layout, planes, _) = image.plane_handles()?;
    let format = match layout.sample {
        SampleType::Float => SampleFormat::Float32,
        _ => SampleFormat::Integer(layout.depth.into()),
    };
    let quant = Quantisation::new(format)
        .ok_or_else(|| failed("the filters cannot take this kind of samples"))?;
    let rounded = |code| {
        (f64::from(code) * quant.inverse)
            .round_ties_even()
            .clamp(0.0, quant.max_value)
    };

    let mut changed = Vec::with_capacity(planes.len());
    for (index, plane) in planes.iter().enumerate() {
        let mut samples = samples(plane)?;
        let (width, height) = (plane.width as usize, plane.height as usize);
        // Only the first plane is changed, which is the Y of YUV.
        if index == 0 {
            let size = (width, height, plane.channels);
            let colors = if layout.space == Space::Rgb { 3 } else { 1 };
            match &mut samples {
                Samples::U8(samples) => sharpen(samples, size, colors, params, quant, |code| {
                    rounded(code) as u8
                }),
                Samples::U16(samples) => sharpen(samples, size, colors, params, quant, |code| {
                    rounded(code) as u16
                }),
                Samples::F32(samples) => sharpen(samples, size, colors, params, quant, |code| {
                    (f64::from(code) * quant.inverse) as f32
                }),
                _ => Err(failed("the filters cannot take this kind of samples")),
            }?;
        }
        let mut shape = vec![height, width];
        if plane.channels > 1 {
            shape.push(plane.channels);
        }
        changed.push((samples, shape));
    }
    let image = image.with_planes(changed).map_err(failed)?;
    if layout.space == Space::Lab {
        to_srgb(&image)
    } else {
        Ok(image)
    }
}

/// Changes the first `colors` of the `stride` samples of every pixel.
fn sharpen<T: Copy + Into<f32>>(
    samples: &mut [T],
    (width, height, stride): (usize, usize, usize),
    colors: usize,
    params: &Params,
    quant: Quantisation,
    write: impl Fn(f32) -> T,
) -> Result<(), ImageError> {
    let code = |sample: T| {
        let code = sample.into() * quant.scale;
        // Lossy float pages go a little past black and white, which PNG cannot hold.
        if quant.float {
            code.clamp(0.0, 255.0)
        } else {
            code
        }
    };
    let mut workspace = Workspace::new();
    workspace
        .prepare(width, height)
        .map_err(|error| failed(error.message()))?;
    for (pixel, luma) in samples.chunks_exact(stride).zip(workspace.luma_mut()) {
        *luma = if colors == 3 {
            code(pixel[0]) * LUMA_WEIGHTS[0]
                + code(pixel[1]) * LUMA_WEIGHTS[1]
                + code(pixel[2]) * LUMA_WEIGHTS[2]
        } else {
            code(pixel[0])
        };
    }
    workspace
        .restore(width, height, params)
        .map_err(|error| failed(error.message()))?;
    let lumas = workspace.restored().iter().zip(workspace.luma());
    for (pixel, (&restored, &luma)) in samples.chunks_exact_mut(stride).zip(lumas) {
        if colors == 3 {
            let [r, g, b] = [code(pixel[0]), code(pixel[1]), code(pixel[2])];
            // The same amount for all three, so that none of them clips.
            let offset = (restored - luma)
                .max(-r.min(g).min(b))
                .min(255.0 - r.max(g).max(b));
            for (sample, value) in pixel.iter_mut().zip([r, g, b]) {
                *sample = write(value + offset);
            }
        } else {
            pixel[0] = write(restored);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use lukisan::png::{PngFormat, PngOptions};

    use super::*;
    use crate::codec::tests::{page, pixels};
    use crate::codec::{encode_png, open_bytes};

    fn params(method: Method) -> Params {
        Params {
            method,
            strength: method.default_strength(),
            ..Params::default()
        }
    }

    /// A soft edge between dark and light, with `tint` added to the channels.
    fn edge(format: PngFormat, tint: [u8; 4]) -> Image {
        let sample = |x: usize, _, channel: usize| {
            [40, 40, 40, 70, 130, 190, 220, 220][x.min(7)] + tint[channel]
        };
        open_bytes(page(format, (8, 8), sample)).unwrap()
    }

    #[test]
    fn edges_get_steeper() {
        for method in [Method::Deconvolution, Method::EdgeSharpen] {
            let gray = deblur(&edge(PngFormat::Gray, [0; 4]), &params(method)).unwrap();
            let row = pixels(&gray)[..8].to_vec();
            assert!(row[3] < 70 && row[5] > 190, "{method:?}: {row:?}");

            // Alpha is not touched, and the color keeps its tint.
            let color = edge(PngFormat::Rgba, [0, 10, 20, 0]);
            let color = pixels(&deblur(&color, &params(method)).unwrap());
            for pixel in color.as_chunks::<4>().0 {
                assert_eq!(pixel[1] - pixel[0], 10, "{method:?}");
                assert_eq!(pixel[2] - pixel[0], 20, "{method:?}");
            }
            assert_eq!(color[3 * 4 + 3], 70);
        }
    }

    #[test]
    fn deep_pages_stay_deep() {
        let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
        let row = [
            10_000, 10_000, 10_000, 18_000, 33_000, 48_000, 56_000, 56_000,
        ];
        let samples: Vec<u16> = row.repeat(8);
        let data = lukisan::encode_png(samples.as_slice(), 8, 8, &options).unwrap();
        let image = open_bytes(data).unwrap();
        let sharp = deblur(&image, &params(Method::EdgeSharpen)).unwrap();
        assert_eq!(sharp.bit_depth(), 16);
        let again = open_bytes(encode_png(&sharp).unwrap()).unwrap();
        assert!(again.bit_depth() == 16 && pixels(&again) != pixels(&image));
    }

    #[test]
    fn what_png_cannot_hold_comes_back_in_rgb() {
        let gray = edge(PngFormat::Rgb, [0; 4]);
        let to = |space| {
            gray.convert(Target {
                space: Some(space),
                ..Target::default()
            })
            .unwrap()
        };
        let lab = Profile::builtin("lab").unwrap();
        let lab = gray.icc_transform(&lab, None, Default::default()).unwrap();
        for image in [lab, to(Space::Cmyk), to(Space::Yuv)] {
            let space = image.layout().space;
            let sharp = deblur(&image, &params(Method::Deconvolution)).unwrap();
            let again = open_bytes(encode_png(&sharp).unwrap()).unwrap();
            assert_eq!((again.mode(), again.size()), ("RGB", (8, 8)), "{space:?}");
        }
    }

    #[test]
    fn float_pages_may_overshoot() {
        let row = [-0.02f32, 0.1, 0.2, 0.4, 0.6, 0.8, 0.9, 1.02];
        let samples = row.iter().flat_map(|&sample| [sample; 3]).collect();
        let one = std::num::NonZeroUsize::MIN;
        let shape = vec![1, 8, 3];
        let image =
            gambaran::edit::from_samples(Samples::F32(samples), shape, None, None, None, None, one)
                .unwrap();
        let sharp = deblur(&image, &params(Method::EdgeSharpen)).unwrap();
        let (_, planes, _) = sharp.plane_handles().unwrap();
        let made = super::samples(&planes[0]).unwrap().floats();
        assert!(made.iter().all(|sample| (0.0..=1.0).contains(sample)));
        assert!(made[3 * 3] < 0.4 && made[4 * 3] > 0.6, "{made:?}");
    }
}
