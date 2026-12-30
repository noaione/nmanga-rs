//! Make PNG and JPEG files smaller, from `optimizer.py`.

use std::path::Path;

use lukisan::{JpegOptimizeOptions, PngFilterStrategy, PngOptimizeOptions, PngStripChunks};

use crate::codec::{ImageError, encode_jpeg, open_bytes};
use crate::threads;

/// The quality of a JPEG that is encoded again.
const AGGRESSIVE_QUALITY: u8 = 97;

/// What can be optimized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
}

impl Kind {
    /// By the extension of the file name.
    pub fn of(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        match extension.as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            _ => None,
        }
    }
}

/// Make a file smaller, or give it back if that does not work.
///
/// `level` goes from 0 to 6 and is for PNG only. The pixels stay the same, unless `aggressive`
/// encodes a JPEG again.
pub fn optimize(
    data: Vec<u8>,
    kind: Kind,
    aggressive: bool,
    level: u8,
) -> Result<Vec<u8>, ImageError> {
    let best = match kind {
        Kind::Png => {
            let reduce = aggressive.then_some(true);
            let options = PngOptimizeOptions {
                bit_depth_reduction: reduce,
                color_type_reduction: reduce,
                palette_reduction: reduce,
                grayscale_reduction: reduce,
                ..png_options(level)
            };
            threads::in_pool(|| lukisan::optimize_png(&data, &options))?
        }
        Kind::Jpeg => {
            let best = lukisan::optimize_jpeg(&data, &JpegOptimizeOptions::default())?;
            match aggressive.then(|| encode_again(data.clone())).flatten() {
                Some(again) if again.len() < best.len() => again,
                _ => best,
            }
        }
    };
    Ok(if best.len() < data.len() { best } else { data })
}

/// A JPEG without its colors. Its brightness stays exactly as it is. `is_small` takes longer.
pub fn jpeg_to_gray(data: &[u8], is_small: bool) -> Result<Vec<u8>, ImageError> {
    let options = JpegOptimizeOptions {
        grayscale: true,
        // It is for red, green and blue.
        keep_icc: false,
        progressive_search: is_small,
        ..JpegOptimizeOptions::default()
    };
    Ok(lukisan::optimize_jpeg(data, &options)?)
}

/// How the colors of a page as a PNG may be stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Colors {
    Any,
    /// Only in gray. A palette can be smaller, but then others take the page for one in color.
    Gray,
    /// As they are, since they already are in as few bits as they fit in.
    Packed,
}

/// Like [`optimize`], for a page as a PNG.
///
/// For one that `is_flat` or packed, only a single filter is tried. It nearly always is the best one for text
/// and scans in black and white. Each filter and each way to store the colors takes as long again.
pub fn optimize_page(
    data: Vec<u8>,
    level: u8,
    colors: Colors,
    is_flat: bool,
) -> Result<Vec<u8>, ImageError> {
    let is_packed = colors == Colors::Packed;
    let as_it_is = is_packed.then_some(false);
    let options = PngOptimizeOptions {
        color_type_reduction: (colors != Colors::Any).then_some(false),
        bit_depth_reduction: as_it_is,
        palette_reduction: as_it_is,
        grayscale_reduction: as_it_is,
        filters: (is_flat || is_packed).then(|| vec![PngFilterStrategy::None]),
        ..png_options(level)
    };
    let best = threads::in_pool(|| lukisan::optimize_png(&data, &options))?;
    Ok(if best.len() < data.len() { best } else { data })
}

fn png_options(level: u8) -> PngOptimizeOptions {
    PngOptimizeOptions {
        level,
        strip: Some(PngStripChunks::Safe),
        optimize_alpha: Some(true),
        ..PngOptimizeOptions::default()
    }
}

/// `None` if that is not possible, as the file is fine without it.
fn encode_again(data: Vec<u8>) -> Option<Vec<u8>> {
    let image = open_bytes(data).ok()?;
    if !matches!(image.mode(), "L" | "RGB") {
        return None;
    }
    encode_jpeg(&image, AGGRESSIVE_QUALITY, true).ok()
}

#[cfg(test)]
mod tests {
    use lukisan::png::{PngFormat, PngOptions};

    use super::*;
    use crate::codec::encode_png_fast_packed;
    use crate::codec::tests::{page, pixels};

    /// Lines on white, stored without compression.
    fn line_art(format: PngFormat) -> Vec<u8> {
        let image = open_bytes(page(format, (160, 120), |x, y, _| {
            if (x + y) % 8 == 0 || y % 40 == 20 {
                0
            } else {
                255
            }
        }));
        let image = image.unwrap();
        let options = PngOptions::new(format).with_compression(0);
        lukisan::encode_png(pixels(&image).as_slice(), 160, 120, &options).unwrap()
    }

    #[test]
    fn png_gets_smaller_and_keeps_its_pixels() {
        let source = line_art(PngFormat::Rgb);
        // The optimizer may store the same colors in another way.
        let rgb = |data: Vec<u8>| {
            let target = gambaran::convert::Target {
                space: Some(gambaran::convert::Space::Rgb),
                alpha: Some(false),
                depth: Some(8),
                ..Default::default()
            };
            pixels(&open_bytes(data).unwrap().convert(target).unwrap())
        };
        for aggressive in [false, true] {
            let small = optimize(source.clone(), Kind::Png, aggressive, 2).unwrap();
            assert!(small.len() < source.len());
            assert!(rgb(small.clone()) == rgb(source.clone()));
            // There is nothing left to do.
            assert!(optimize(small.clone(), Kind::Png, aggressive, 2).unwrap() == small);
        }
    }

    #[test]
    fn a_gray_page_stays_gray() {
        let source = line_art(PngFormat::Gray);
        let before = pixels(&open_bytes(source.clone()).unwrap());
        for is_flat in [false, true] {
            let small = optimize_page(source.clone(), 0, Colors::Gray, is_flat).unwrap();
            assert!(small.len() < source.len());
            let image = open_bytes(small).unwrap();
            assert_eq!(image.mode(), "L");
            assert!(pixels(&image) == before);
        }
    }

    #[test]
    fn a_packed_page_stays_packed() {
        let image = open_bytes(line_art(PngFormat::Gray)).unwrap();
        let source = encode_png_fast_packed(&image).unwrap();
        let small = optimize_page(source.clone(), 0, Colors::Packed, false).unwrap();
        assert!(small.len() < source.len());
        // The bits for each pixel and the kind of colors.
        assert_eq!(small[24..26], source[24..26]);
        assert!(small[24] < 8);
        assert!(pixels(&open_bytes(small).unwrap()) == pixels(&open_bytes(source).unwrap()));
    }

    #[test]
    fn jpeg_keeps_its_pixels_unless_told_otherwise() {
        let image = open_bytes(line_art(PngFormat::Rgb)).unwrap();
        let options = lukisan::jpegli::JpegOptions {
            quality: Some(100),
            progressive_level: Some(0),
            optimize_coding: Some(false),
            ..Default::default()
        };
        let data = pixels(&image);
        let source = lukisan::encode_jpeg(data.as_slice(), 160, 120, &options).unwrap();
        let small = optimize(source.clone(), Kind::Jpeg, false, 2).unwrap();
        assert!(small.len() < source.len());
        let decoded = |data: &[u8]| pixels(&open_bytes(data.to_vec()).unwrap());
        assert_eq!(decoded(&small), decoded(&source));
        let smallest = optimize(source, Kind::Jpeg, true, 2).unwrap();
        assert!(smallest.len() < small.len());
    }

    #[test]
    fn kinds_and_broken_files() {
        for (name, kind) in [
            ("a.png", Some(Kind::Png)),
            ("a.JPG", Some(Kind::Jpeg)),
            ("a.jpeg", Some(Kind::Jpeg)),
            ("a.webp", None),
            ("png", None),
        ] {
            assert_eq!(Kind::of(Path::new(name)), kind, "{name}");
        }
        for kind in [Kind::Png, Kind::Jpeg] {
            assert!(optimize(b"not an image".to_vec(), kind, true, 2).is_err());
        }
    }
}
