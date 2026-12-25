//! Join pages into spreads, split them again, and find the pages that form one, from `spreads.py`.

use gambaran::convert::{Space, Target};
use gambaran::core::pixel::SampleType;
use gambaran::edit::{self, Colour, EditError};
use mangaspreads::{Channels, PageImage, edge_features};
pub use mangaspreads::{
    DetectOptions, DetectionParams, EdgeFeatures, PageFeatures, SpreadResult, detect_from_features,
};

use crate::codec::{Image, ImageError};

fn failed(error: EditError) -> ImageError {
    ImageError::Edit(error.to_string())
}

/// Put pages side by side from left to right, with white below the shorter ones. `gap` pixels of
/// white are added on each side of a seam.
pub fn join(pages: &[Image], gap: u32) -> Result<Image, ImageError> {
    let mut parts: Vec<&Image> = pages.iter().collect();
    let spacer;
    if gap > 0
        && let [first, _, ..] = pages
    {
        let height = pages.iter().map(Image::height).max().unwrap_or_default();
        // White is no ink in CMYK. A gray spacer keeps gray pages gray.
        let (mode, white) = match first.layout().space {
            Space::Cmyk => ("CMYK", 0.0),
            _ => ("L", 255.0),
        };
        let size = (gap.saturating_mul(2), height);
        let white = Some(Colour::One(white));
        spacer = edit::new_image(mode, size, white, 8, None, first.threads()).map_err(failed)?;
        parts = pages
            .iter()
            .flat_map(|page| [&spacer, page])
            .skip(1)
            .collect();
    }
    // No background means white at any depth. A number such as 255 is almost black in 16 bits.
    let joined = edit::join(&parts, "horizontal", None).map_err(failed)?;
    // The spacer has no profile, so joining with it drops the one of the pages.
    if parts.len() > pages.len()
        && let Some(first) = pages.first()
        && pages
            .iter()
            .all(|page| page.icc_profile() == first.icc_profile())
    {
        return Ok(joined.with_profile(first.profile()?.as_ref())?);
    }
    Ok(joined)
}

/// Cut a spread into its left and right page. `gap` is what [`join`] added on each side of the
/// seam, and those pixels are dropped.
pub fn split(spread: &Image, gap: u32) -> Result<(Image, Image), ImageError> {
    let (width, height) = spread.size();
    let content = width
        .checked_sub(gap.saturating_mul(2))
        .filter(|content| *content > 1)
        .ok_or_else(|| {
            ImageError::Edit(format!("a gap of {gap} leaves nothing of {width} pixels"))
        })?;
    let half = content / 2;
    let crop = |left: u32, right: u32| {
        spread
            .crop((left.into(), 0, right.into(), height.into()))
            .map_err(failed)
    };
    Ok((crop(0, half)?, crop(width - (content - half), width)?))
}

/// What detection needs from a page, so that the page itself does not have to stay in memory.
pub fn features(page: &Image) -> Result<EdgeFeatures, ImageError> {
    // Prepared as the goresan binding does it: 8 bits, and detection lays alpha over white.
    let gray = matches!(page.mode(), "L" | "F");
    let page = page.convert(Target {
        space: Some(if gray { Space::Gray } else { Space::Rgb }),
        alpha: Some(page.has_alpha()),
        depth: Some(8),
        sample: Some(SampleType::Integer),
        ..Target::default()
    })?;
    let channels = match (gray, page.has_alpha()) {
        (true, _) => Channels::Gray,
        (false, false) => Channels::Rgb,
        (false, true) => Channels::Rgba,
    };
    let data = page.tobytes()?;
    let page = PageImage::new(page.width(), page.height(), channels, &data)
        .map_err(|error| ImageError::Read(error.to_string()))?;
    Ok(edge_features(&page))
}

#[cfg(test)]
mod tests {
    use lukisan::png::{PngFormat, PngOptions};

    use super::*;
    use crate::codec::tests::{page, pixels};
    use crate::codec::{encode_png, open_bytes};

    fn flat(format: PngFormat, width: usize, height: usize, value: u8) -> Image {
        open_bytes(page(format, (width, height), |_, _, _| value)).unwrap()
    }

    fn row(image: &Image, y: usize) -> Vec<u8> {
        let width = image.width() as usize * image.channels();
        pixels(image)[y * width..][..width].to_vec()
    }

    #[test]
    fn join_puts_pages_side_by_side_on_white() {
        let pages = [
            flat(PngFormat::Rgb, 6, 10, 10),
            flat(PngFormat::Rgb, 4, 8, 200),
        ];
        let joined = join(&pages, 0).unwrap();
        assert_eq!((joined.mode(), joined.size()), ("RGB", (10, 10)));
        assert_eq!(row(&joined, 0), [[10; 18].as_slice(), &[200; 12]].concat());
        assert_eq!(row(&joined, 9), [[10; 18].as_slice(), &[255; 12]].concat());

        let pages = [
            flat(PngFormat::Gray, 4, 10, 10),
            flat(PngFormat::Gray, 4, 10, 200),
        ];
        let joined = join(&pages, 2).unwrap();
        assert_eq!((joined.mode(), joined.size()), ("L", (12, 10)));
        assert_eq!(
            row(&joined, 0),
            [[10; 4], [255; 4], [200; 4]].as_flattened()
        );
    }

    #[test]
    fn deep_pages_are_padded_with_white() {
        let deep = |height: usize| {
            let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
            let samples = vec![0_u16; 2 * height];
            let data = lukisan::encode_png(samples.as_slice(), 2, height, &options).unwrap();
            open_bytes(data).unwrap()
        };
        for gap in [0, 1] {
            let joined = join(&[deep(2), deep(1)], gap).unwrap();
            assert_eq!(joined.bit_depth(), 16);
            // The last pixel is below the shorter page.
            assert!(pixels(&joined).ends_with(&[255, 255]), "gap {gap}");
        }
    }

    #[test]
    fn split_undoes_join() {
        let left = flat(PngFormat::Rgb, 6, 10, 10);
        let right = flat(PngFormat::Rgb, 6, 10, 200);
        for gap in [0, 3] {
            let joined = join(&[left.clone(), right.clone()], gap).unwrap();
            let (first, second) = split(&joined, gap).unwrap();
            assert_eq!(first.size(), (6, 10));
            assert_eq!(pixels(&first), pixels(&left));
            assert_eq!(pixels(&second), pixels(&right));
        }
    }

    #[test]
    fn split_of_an_odd_width_loses_no_column() {
        let spread = open_bytes(page(PngFormat::Gray, (7, 1), |x, _, _| x as u8)).unwrap();
        let (left, right) = split(&spread, 0).unwrap();
        assert_eq!(
            (pixels(&left), pixels(&right)),
            (vec![0, 1, 2], vec![3, 4, 5, 6])
        );
        let (left, right) = split(&spread, 1).unwrap();
        assert_eq!((pixels(&left), pixels(&right)), (vec![0, 1], vec![4, 5, 6]));
        // Nothing, or only one column, is left between the gaps.
        for gap in [3, 4, u32::MAX] {
            assert!(split(&spread, gap).is_err(), "gap {gap}");
        }
    }

    #[test]
    fn halves_of_one_drawing_are_found() {
        // Slanted stripes and blobs, which only continue across the seam of their own page.
        let drawing = |x: usize, y: usize, _| {
            let stripe = ((x * 3 + y) / 23).is_multiple_of(2);
            let blob = ((x / 17) * 31 + (y / 29) * 7).is_multiple_of(5);
            if stripe ^ blob { 30 } else { 230 }
        };
        let spread = open_bytes(page(PngFormat::Gray, (800, 600), drawing)).unwrap();
        let (left, right) = split(&spread, 0).unwrap();
        let entries: Vec<_> = [left, right]
            .iter()
            .zip(1..)
            .map(|(page, number)| {
                let page = open_bytes(encode_png(page).unwrap()).unwrap();
                let features = Some(features(&page).unwrap());
                PageFeatures { number, features }
            })
            .collect();
        let found = detect_from_features(&entries, &DetectOptions::default()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].left, found[0].right), (1, 2));
    }
}
