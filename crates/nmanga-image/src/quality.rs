//! Tell from its headers how a lossy image was encoded.

use std::path::Path;

pub use lukisan::libaom::{AvifEncoder, Tune};

use crate::codec::ImageError;

/// Such as `quality 90, table jpegli, distance 1.00`.
pub fn jpeg(path: &Path) -> Result<String, ImageError> {
    let found = lukisan::estimate_jpeg_quality_file(path).map_err(unknown)?;
    let mut text = match found.quality {
        Some(quality) => format!("quality {quality}, table {}", found.table),
        None => format!("unknown quality, table {}", found.table),
    };
    if let Some(distance) = found.distance {
        text.push_str(&format!(", distance {distance:.2}"));
    }
    if found.xyb {
        text.push_str(", XYB");
    }
    Ok(text)
}

/// Such as `quality 82, quantizer 20, segments [20, 24]`, or `lossless`.
pub fn webp(path: &Path) -> Result<String, ImageError> {
    let found = lukisan::estimate_webp_quantizers_file(path).map_err(unknown)?;
    if found.lossless {
        return Ok("lossless".into());
    }
    let quality = match found.quality {
        // Halves go to the even number, as in Python.
        Some(quality) => format!("quality {}", quality.round_ties_even()),
        None => "unknown quality".into(),
    };
    Ok(format!(
        "{quality}, quantizer {}, segments {:?}",
        found.base_q, found.segment_q
    ))
}

/// Such as `quality 75, quantizer 15, base_q_idx 60`. More than one quality can give the same
/// quantizer, which adds the range. The encoder and its tune are a guess of the caller.
pub fn avif(path: &Path, encoder: AvifEncoder, tune: Tune) -> Result<String, ImageError> {
    let found = lukisan::estimate_avif_quality_file(path, encoder, tune).map_err(unknown)?;
    let (low, high) = found.quality;
    let middle = (u16::from(low) + u16::from(high)).div_ceil(2);
    let range = if low == high {
        String::new()
    } else {
        format!(" ({low}-{high})")
    };
    Ok(format!(
        "quality {middle}{range}, quantizer {}, base_q_idx {}",
        found.quantizer, found.base_q_idx
    ))
}

fn unknown(error: lukisan::Error) -> ImageError {
    ImageError::Quality(error.to_string())
}

#[cfg(test)]
mod tests {
    use lukisan::gambaran::{GambaranImage, encode_libaom, encode_webp};
    use lukisan::libaom::LibaomOptions;
    use lukisan::png::PngFormat;
    use lukisan::webp::WebpOptions;
    use tempfile::TempDir;

    use super::*;
    use crate::codec::tests::page;
    use crate::codec::{encode_jpeg, open_bytes};

    #[test]
    fn qualities_are_found_again() {
        let dir = TempDir::new().unwrap();
        let file = |name: &str, data: Vec<u8>| {
            let path = dir.path().join(name);
            std::fs::write(&path, data).unwrap();
            path
        };
        let data = page(PngFormat::Rgb, (64, 64), |x, y, channel| {
            (x * 7 + y * 3 + channel * 50) as u8
        });
        let image = open_bytes(data).unwrap();
        let (_, planes, _) = image.plane_handles().unwrap();
        let source = GambaranImage::from_raster(&planes[0]);

        let path = file("a.jpg", encode_jpeg(&image, 85, false).unwrap());
        assert!(jpeg(&path).unwrap().starts_with("quality 85, table jpegli"));

        let lossy = WebpOptions {
            quality: Some(82.0),
            ..WebpOptions::default()
        };
        let path = file("a.webp", encode_webp(source, &lossy).unwrap());
        assert!(webp(&path).unwrap().starts_with("quality 8"));
        let lossless = WebpOptions {
            lossless: Some(true),
            ..WebpOptions::default()
        };
        let path = file("b.webp", encode_webp(source, &lossless).unwrap());
        assert_eq!(webp(&path).unwrap(), "lossless");

        let options = LibaomOptions {
            quality: Some(80),
            ..LibaomOptions::default()
        };
        let path = file("a.avif", encode_libaom(source, &options).unwrap());
        let found = avif(&path, AvifEncoder::Libaom, Tune::Iq).unwrap();
        // 80 and 81 give the same quantizer, and the middle is rounded up.
        assert_eq!(found, "quality 81 (80-81), quantizer 15, base_q_idx 60");

        let broken = file("broken", b"RIFF0000WEBP".to_vec());
        assert!(jpeg(&broken).is_err() && webp(&broken).is_err());
        assert!(avif(&broken, AvifEncoder::Libaom, Tune::Iq).is_err());
    }
}
