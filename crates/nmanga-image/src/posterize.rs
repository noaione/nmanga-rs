//! Reduce the shades of gray pages, so that they fit in fewer bits, from `autolevel.py`.
//!
//! All of it works on 8 bits, as no result has more shades than that.

use std::ops::RangeInclusive;

use gambaran::edit::LutInput;
use mangafilters::gray_shades::analyze_gray_shades;
use mangafilters::histogram::Histogram;
pub use mangafilters::posterize::{
    AUTO_MAX_BLOCK_FC_PCT, AUTO_MAX_BLOCK_SMOOTH_MAE, BandingReport,
};
use mangafilters::posterize::{
    lloyd_max_levels, measure_lut_banding, posterize_lut, posterize_lut_from_levels_u8,
};

use crate::codec::{Image, ImageError, eight_bits, is_stored_gray};
use crate::light::{FULL, decoded, encoded};

/// Which shades are left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The same distance between all of them.
    Even,
    /// The ones that are closest to those of the page.
    Lloyd,
}

/// Spatial banding limits that a posterized page must stay within.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BandingLimits {
    /// Worst block false-contour pair percentage.
    pub max_fc_pct: f64,
    /// Worst block smooth-interior mean absolute error, in 0..=255 shades.
    pub max_smooth_mae: f64,
}

impl Default for BandingLimits {
    fn default() -> Self {
        Self {
            max_fc_pct: AUTO_MAX_BLOCK_FC_PCT,
            max_smooth_mae: AUTO_MAX_BLOCK_SMOOTH_MAE,
        }
    }
}

/// Outcome of [`auto_bits`].
pub enum AutoPosterize {
    /// Already has at most 16 distinct shades (fits in `bits` with no loss).
    Lossless { bits: u8, image: Image },
    /// Posterized to `bits` within the banding limits.
    Posterized {
        bits: u8,
        image: Image,
        report: BandingReport,
    },
    /// Kept unchanged because every tested depth would cause banding.
    Skipped(BandingReport),
}

/// The shades that more than `threshold` percent of the pixels have, the most common one first.
pub fn shades(image: &Image, threshold: f64) -> Result<Vec<u8>, ImageError> {
    let gray = is_stored_gray(image);
    let image = eight_bits(image, gray)?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.tobytes()?;
    let histogram = if gray {
        Histogram::from_plane(&data, width, width, height)
    } else {
        Histogram::from_rgb_interleaved(&data, width * 3, width, height)
    }
    .ok_or(ImageError::Count)?;
    Ok(analyze_gray_shades(&histogram, threshold)
        .iter()
        .map(|shade| shade.shade as u8)
        .collect())
}

/// How many bits so many shades need in a PNG, which has 1, 2, 4 or 8.
pub fn bits_for(shades: usize) -> u8 {
    match shades {
        ..=2 => 1,
        3..=4 => 2,
        5..=16 => 4,
        _ => 8,
    }
}

/// Convert to gray with the shades that fit in `bits`, from 1 to 8.
pub fn by_bits(image: &Image, bits: u8, method: Method) -> Result<Image, ImageError> {
    let image = eight_bits(image, true)?;
    let table = match method {
        Method::Even => even_lut(bits)?,
        Method::Lloyd => {
            let (width, height) = (image.width() as usize, image.height() as usize);
            let data = image.tobytes()?;
            let histogram =
                Histogram::from_plane(&data, width, width, height).ok_or(ImageError::Count)?;
            lloyd_lut(histogram.counts(), bits)?
        }
    };
    apply_lut(&image, &table)
}

/// Convert to gray with the shades that fit in `bits`, unless spatial banding exceeds `limits`.
///
/// The banding check runs on the candidate LUT before building the output image, so skipped pages
/// pay only one scan of the gray plane.
pub fn by_bits_checked(
    image: &Image,
    bits: u8,
    method: Method,
    limits: BandingLimits,
) -> Result<(Option<Image>, BandingReport), ImageError> {
    let image = eight_bits(image, true)?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.tobytes()?;
    let table = match method {
        Method::Even => even_lut(bits)?,
        Method::Lloyd => {
            let histogram =
                Histogram::from_plane(&data, width, width, height).ok_or(ImageError::Count)?;
            lloyd_lut(histogram.counts(), bits)?
        }
    };
    let report = measure_lut_banding(&data, width, width, height, &table)
        .map_err(|error| ImageError::Edit(error.message().to_owned()))?;
    if report.passes(limits.max_fc_pct, limits.max_smooth_mae) {
        Ok((Some(apply_lut(&image, &table)?), report))
    } else {
        Ok((None, report))
    }
}

/// Convert to gray with `count` shades, 3 or more, and as much light as before. None if that exceeds `limits`.
pub fn by_light(
    image: &Image,
    count: u8,
    limits: Option<BandingLimits>,
) -> Result<Option<Image>, ImageError> {
    let image = eight_bits(image, true)?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.tobytes()?;
    let histogram = Histogram::from_plane(&data, width, width, height).ok_or(ImageError::Count)?;
    let table = light_lut(histogram.counts(), count)?;
    if let Some(limits) = limits {
        let report = measure_lut_banding(&data, width, width, height, &table)
            .map_err(|error| ImageError::Edit(error.message().to_owned()))?;
        if !report.passes(limits.max_fc_pct, limits.max_smooth_mae) {
            return Ok(None);
        }
    }
    apply_lut(&image, &table).map(Some)
}

/// Pick the lowest bit depth in `range` that posterizes `image` without exceeding `limits`.
///
/// Pages that already have at most 16 distinct shades return [`AutoPosterize::Lossless`] with no
/// pixel changes; otherwise each bit depth in `range` is evaluated against the same histogram.
pub fn auto_bits(
    image: &Image,
    range: RangeInclusive<u8>,
    method: Method,
    limits: BandingLimits,
) -> Result<AutoPosterize, ImageError> {
    let image = eight_bits(image, true)?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.tobytes()?;
    let histogram = Histogram::from_plane(&data, width, width, height).ok_or(ImageError::Count)?;
    let counts = histogram.counts();
    let unique = counts.iter().filter(|&&count| count > 0).count();
    if unique <= 16 {
        return Ok(AutoPosterize::Lossless {
            bits: bits_for(unique),
            image,
        });
    }

    let mut last_report = None;
    for bits in range {
        let table = match method {
            Method::Even => even_lut(bits)?,
            Method::Lloyd => lloyd_lut(counts, bits)?,
        };
        let report = measure_lut_banding(&data, width, width, height, &table)
            .map_err(|error| ImageError::Edit(error.message().to_owned()))?;
        if report.passes(limits.max_fc_pct, limits.max_smooth_mae) {
            return Ok(AutoPosterize::Posterized {
                bits,
                image: apply_lut(&image, &table)?,
                report,
            });
        }
        last_report = Some(report);
    }

    match last_report {
        Some(report) => Ok(AutoPosterize::Skipped(report)),
        None => Err(ImageError::Edit(
            "posterize bit range must not be empty".to_owned(),
        )),
    }
}

fn even_lut(bits: u8) -> Result<[u8; 256], ImageError> {
    posterize_lut(bits).ok_or_else(|| ImageError::Edit(format!("cannot posterize to {bits} bits")))
}

/// The shades are evenly spaced in light, as those of blocks of pixels in black and white are. By how they look,
/// faint dots would become white.
///
/// Each one gets the light that its pixels have together. The darkest and lightest shade of the page stay, so the
/// ones between make up for what joins those.
fn light_lut(counts: &[u64], count: u8) -> Result<[u8; 256], ImageError> {
    if count < 3 {
        return Err(ImageError::Edit(format!(
            "cannot posterize to {count} shades with the same light"
        )));
    }
    let last = usize::from(count) - 1;
    let light = decoded().map(|light| f64::from(light) / f64::from(FULL));
    let is_used = |&shade: &usize| counts[shade] > 0;
    let darkest = (0..256).find(is_used).ok_or(ImageError::Count)?;
    let lightest = (0..256).rfind(is_used).ok_or(ImageError::Count)?;
    if darkest == lightest {
        return Ok(std::array::from_fn(|shade| shade as u8));
    }
    let (dark, bright) = (light[darkest], light[lightest]);
    let group = |shade: usize| {
        let part = (light[shade] - dark) / (bright - dark);
        (part.clamp(0.0, 1.0) * last as f64).round() as usize
    };
    let mut pixels = vec![0.0; last + 1];
    let mut sums = vec![0.0; last + 1];
    for (shade, &count) in counts.iter().enumerate() {
        pixels[group(shade)] += count as f64;
        sums[group(shade)] += count as f64 * light[shade];
    }
    let mut levels: Vec<f64> = pixels
        .iter()
        .zip(&sums)
        .map(|(&pixels, sum)| if pixels > 0.0 { sum / pixels } else { dark })
        .collect();
    (levels[0], levels[last]) = (dark, bright);
    let missing = sums[0] - pixels[0] * dark + sums[last] - pixels[last] * bright;
    let room = |level: f64| (level - dark).min(bright - level);
    let between: f64 = (1..last).map(|at| pixels[at] * room(levels[at])).sum();
    if between > 0.0 {
        // More than half of the room would no longer look like the same shade.
        let part = (missing / between).clamp(-0.5, 0.5);
        for level in &mut levels[1..last] {
            *level += part * room(*level);
        }
    }
    let shades = encoded();
    Ok(std::array::from_fn(|shade| {
        shades[(levels[group(shade)] * f64::from(FULL)).round() as usize]
    }))
}

fn lloyd_lut(counts: &[u64], bits: u8) -> Result<[u8; 256], ImageError> {
    if !(1..=8).contains(&bits) {
        return Err(ImageError::Edit(format!("cannot posterize to {bits} bits")));
    }
    lloyd_max_levels(counts, 1 << bits)
        .and_then(|levels| posterize_lut_from_levels_u8(&levels))
        .map_err(|error| ImageError::Edit(error.message().to_owned()))
}

fn apply_lut(image: &Image, table: &[u8; 256]) -> Result<Image, ImageError> {
    image
        .lut(LutInput::List(table.map(f32::from).to_vec()))
        .map_err(|error| ImageError::Edit(error.to_string()))
}

/// Convert to a palette of exactly `shades`, with dithering for what is in between.
pub fn by_shades(image: &Image, shades: &[u8]) -> Result<Image, ImageError> {
    let palette = shades.iter().map(|&shade| [shade, shade, shade, 0]);
    eight_bits(image, true)?
        .quantize(Some((palette.collect(), 3)), None, Some("floyd-steinberg"))
        .map_err(|error| ImageError::Edit(error.to_string()))
}

/// The SSIMULACRA2 score, which is 100 if both look the same. It needs 8x8 pixels.
pub fn similarity(original: &Image, changed: &Image) -> Result<f64, ImageError> {
    let both = [original, changed];
    let gray = both.into_iter().all(is_stored_gray);
    let [original_data, changed_data] =
        both.map(|image| eight_bits(image, gray).and_then(|image| Ok(image.tobytes()?)));
    // Three channels that are the same take three times as long.
    let score = if gray {
        lukisan::ssimulacra2_gray
    } else {
        lukisan::ssimulacra2
    };
    let (width, height) = (original.width() as usize, original.height() as usize);
    score(
        original_data?.as_slice(),
        changed_data?.as_slice(),
        width,
        height,
    )
    .map_err(|error| ImageError::Quality(error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use lukisan::png::{PngFormat, PngOptions};

    use super::*;
    use crate::codec::tests::{page, pixels};
    use crate::codec::{encode_png, open_bytes};

    fn strip(values: &[u8]) -> Image {
        let sample = |x: usize, _, _| values[x % values.len()];
        open_bytes(page(PngFormat::Gray, (32, 32), sample)).unwrap()
    }

    fn distinct(image: &Image) -> BTreeSet<u8> {
        pixels(&eight_bits(image, true).unwrap())
            .into_iter()
            .collect()
    }

    #[test]
    fn shades_are_sorted_by_share() {
        assert_eq!(shades(&strip(&[15, 240, 240]), 1.0).unwrap(), [240, 15]);
        assert_eq!(shades(&strip(&[15, 240, 240, 240]), 30.0).unwrap(), [240]);
        assert!(shades(&strip(&[15, 240]), 60.0).unwrap().is_empty());
        let bits = [0, 1, 2, 3, 4, 5, 16, 17, 256].map(bits_for);
        assert_eq!(bits, [1, 1, 1, 2, 2, 4, 4, 8, 8]);
    }

    #[test]
    fn bits_limit_the_shades() {
        let image = strip(&[0, 60, 130, 255]);
        let even = by_bits(&image, 1, Method::Even).unwrap();
        assert_eq!(distinct(&even), BTreeSet::from([0, 255]));
        assert_eq!(even.mode(), "L");
        // These are the shades of the page, so nothing changes.
        let lloyd = by_bits(&image, 2, Method::Lloyd).unwrap();
        assert_eq!(pixels(&lloyd), pixels(&image));
        assert!(by_bits(&image, 9, Method::Even).is_err());
    }

    #[test]
    fn few_shades_have_the_same_light() {
        let light = decoded();
        let sum = |image: &Image| -> f64 {
            let pixels = pixels(image);
            let light = pixels
                .iter()
                .map(|&pixel| f64::from(light[usize::from(pixel)]));
            light.sum::<f64>() / pixels.len() as f64 / f64::from(FULL)
        };
        let dots = strip(&[
            0, 0, 0, 20, 50, 90, 120, 160, 200, 230, 240, 250, 255, 255, 255, 255,
        ]);
        let few = by_light(&dots, 5, None).unwrap().unwrap();
        assert_eq!(distinct(&few).len(), 5);
        assert!(distinct(&few).is_superset(&BTreeSet::from([0, 255])));
        assert!((sum(&dots) - sum(&few)).abs() < 0.002);
        // The closest shades are not that good.
        let closest = by_bits(&dots, 2, Method::Lloyd).unwrap();
        assert!((sum(&dots) - sum(&closest)).abs() > 0.004);
        // Faint dots do not become white, and the ink of the page stays as it is.
        let mut scan = [255; 32];
        scan[..6].copy_from_slice(&[40, 40, 40, 40, 120, 232]);
        let few = by_light(&strip(&scan), 5, None).unwrap().unwrap();
        let shades = distinct(&few);
        assert!(shades.contains(&40) && shades.contains(&255));
        assert!(
            shades.iter().any(|shade| (200..250).contains(shade)),
            "{shades:?}"
        );
        assert_eq!(
            distinct(&by_light(&strip(&[70]), 5, None).unwrap().unwrap()),
            BTreeSet::from([70])
        );
        assert!((0..3).all(|count| by_light(&dots, count, None).is_err()));
        // Smooth shades would become stripes.
        let gradient = open_bytes(page(PngFormat::Gray, (256, 256), |x, _, _| x as u8)).unwrap();
        let few = by_light(&gradient, 5, Some(BandingLimits::default())).unwrap();
        assert!(few.is_none());
    }

    #[test]
    fn shades_are_kept_and_dithered() {
        let posterized = by_shades(&strip(&[102]), &[0, 85, 170, 255]).unwrap();
        let again = open_bytes(encode_png(&posterized).unwrap()).unwrap();
        assert_eq!(again.mode(), "P");
        // Both neighbours are used, not only the closest one.
        assert_eq!(distinct(&again), BTreeSet::from([85, 170]));
    }

    #[test]
    fn deep_pages_become_smaller_ones() {
        let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
        let samples: Vec<u16> = (0..1024).map(|at| at % 4 * 85 * 257).collect();
        let data = lukisan::encode_png(samples.as_slice(), 32, 32, &options).unwrap();
        let image = open_bytes(data).unwrap();
        let mut found = shades(&image, 0.01).unwrap();
        found.sort_unstable();
        assert_eq!(found, [0, 85, 170, 255]);
        for posterized in [by_shades(&image, &found), by_bits(&image, 2, Method::Lloyd)] {
            let posterized = posterized.unwrap();
            assert_eq!(posterized.bit_depth(), 8);
            assert_eq!(distinct(&posterized), BTreeSet::from([0, 85, 170, 255]));
        }
    }

    #[test]
    fn similarity_falls_with_the_shades() {
        let ramp: Vec<u8> = (0..32).map(|x| x * 8).collect();
        let image = strip(&ramp);
        let score = |bits| similarity(&image, &by_bits(&image, bits, Method::Even).unwrap());
        assert!(similarity(&image, &image).unwrap() > 99.9);
        assert!(score(1).unwrap() < score(5).unwrap());
    }

    #[test]
    fn banding_check_rejects_smooth_gradients_and_passes_flat_art() {
        let gradient = open_bytes(page(PngFormat::Gray, (256, 256), |x, _, _| x as u8)).unwrap();
        let (made, report) =
            by_bits_checked(&gradient, 4, Method::Lloyd, BandingLimits::default()).unwrap();
        assert!(
            made.is_none(),
            "expected 4-bit gradient to skip: {report:?}"
        );
        assert!(!report.passes_auto());

        // 4-bit only skips; 4..=6 picks 6-bit where smooth error is small.
        assert!(matches!(
            auto_bits(&gradient, 4..=4, Method::Lloyd, BandingLimits::default()).unwrap(),
            AutoPosterize::Skipped(_)
        ));
        assert!(matches!(
            auto_bits(&gradient, 4..=6, Method::Lloyd, BandingLimits::default()).unwrap(),
            AutoPosterize::Posterized { bits: 6, .. }
        ));

        // Few shades hit the lossless path directly.
        let flat = strip(&[0, 80, 170, 255]);
        assert!(matches!(
            auto_bits(&flat, 4..=4, Method::Lloyd, BandingLimits::default()).unwrap(),
            AutoPosterize::Lossless { bits: 2, .. }
        ));
    }
}
