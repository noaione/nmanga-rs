//! Tell from its headers how a lossy image was encoded.

use std::path::Path;

pub use lukisan::libaom::{AvifEncoder, Tune};

use crate::codec::ImageError;

/// The quality, the table, the distance and `XYB`, such as `90`, `jpegli`, `1.00` and nothing.
pub fn jpeg(path: &Path) -> Result<[String; 4], ImageError> {
    format_jpeg(lukisan::estimate_jpeg_quality_file(path))
}

/// Like [`jpeg`], for the contents of a file.
pub fn jpeg_bytes(data: &[u8]) -> Result<[String; 4], ImageError> {
    format_jpeg(lukisan::estimate_jpeg_quality(data))
}

fn format_jpeg(
    found: lukisan::Result<lukisan::jpegli::QualityEstimate>,
) -> Result<[String; 4], ImageError> {
    let found = found.map_err(unknown)?;
    Ok([
        found
            .quality
            .map_or("unknown".into(), |quality| quality.to_string()),
        found.table.to_string(),
        found
            .distance
            .map_or(String::new(), |distance| format!("{distance:.2}")),
        if found.xyb { "XYB" } else { "" }.into(),
    ])
}

/// The quality, the quantizer and the one of each segment, such as `82`, `20` and `20, 24`. For a
/// lossless image it is only `lossless`.
pub fn webp(path: &Path) -> Result<[String; 3], ImageError> {
    format_webp(lukisan::estimate_webp_quantizers_file(path))
}

/// Like [`webp`], for the contents of a file.
pub fn webp_bytes(data: &[u8]) -> Result<[String; 3], ImageError> {
    format_webp(lukisan::estimate_webp_quantizers(data))
}

fn format_webp(
    found: lukisan::Result<lukisan::webp::WebpEstimate>,
) -> Result<[String; 3], ImageError> {
    let found = found.map_err(unknown)?;
    if found.lossless {
        return Ok(["lossless".into(), String::new(), String::new()]);
    }
    let quality = match found.quality {
        // Halves go to the even number, as in Python.
        Some(quality) => quality.round_ties_even().to_string(),
        None => "unknown".into(),
    };
    let segments: Vec<String> = found.segment_q.iter().map(ToString::to_string).collect();
    Ok([quality, found.base_q.to_string(), segments.join(", ")])
}

/// The quality, the quantizer and `base_q_idx`, such as `75`, `15` and `60`. More than one quality can give the same
/// quantizer, which adds the range. The encoder and its tune are a guess of the caller.
pub fn avif(path: &Path, encoder: AvifEncoder, tune: Tune) -> Result<[String; 3], ImageError> {
    format_avif(lukisan::estimate_avif_quality_file(path, encoder, tune))
}

/// Like [`avif`], for the contents of a file.
pub fn avif_bytes(
    data: &[u8],
    encoder: AvifEncoder,
    tune: Tune,
) -> Result<[String; 3], ImageError> {
    format_avif(lukisan::estimate_avif_quality(data, encoder, tune))
}

fn format_avif(
    found: lukisan::Result<lukisan::libaom::AvifQualityEstimate>,
) -> Result<[String; 3], ImageError> {
    let found = found.map_err(unknown)?;
    let (low, high) = found.quality;
    let middle = (u16::from(low) + u16::from(high)).div_ceil(2);
    let range = if low == high {
        String::new()
    } else {
        format!(" ({low}-{high})")
    };
    Ok([
        format!("{middle}{range}"),
        found.quantizer.to_string(),
        found.base_q_idx.to_string(),
    ])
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

        let jpg = encode_jpeg(&image, 85, false).unwrap();
        let path = file("a.jpg", jpg.clone());
        assert_eq!(jpeg(&path).unwrap()[..2], ["85", "jpegli"]);
        assert_eq!(jpeg_bytes(&jpg).unwrap()[..2], ["85", "jpegli"]);

        let lossy = WebpOptions {
            quality: Some(82.0),
            ..WebpOptions::default()
        };
        let webp_data = encode_webp(source, &lossy).unwrap();
        let path = file("a.webp", webp_data.clone());
        assert!(webp(&path).unwrap()[0].starts_with('8'));
        assert_eq!(webp_bytes(&webp_data).unwrap(), webp(&path).unwrap());
        let lossless = WebpOptions {
            lossless: Some(true),
            ..WebpOptions::default()
        };
        let path = file("b.webp", encode_webp(source, &lossless).unwrap());
        assert_eq!(webp(&path).unwrap(), ["lossless", "", ""]);

        let options = LibaomOptions {
            quality: Some(80),
            ..LibaomOptions::default()
        };
        let avif_data = encode_libaom(source, &options).unwrap();
        let path = file("a.avif", avif_data.clone());
        let found = avif(&path, AvifEncoder::Libaom, Tune::Iq).unwrap();
        // 80 and 81 give the same quantizer, and the middle is rounded up.
        assert_eq!(found, ["81 (80-81)", "15", "60"]);
        assert_eq!(
            avif_bytes(&avif_data, AvifEncoder::Libaom, Tune::Iq).unwrap(),
            found
        );

        let broken = file("broken", b"RIFF0000WEBP".to_vec());
        assert!(jpeg(&broken).is_err() && webp(&broken).is_err());
        assert!(avif(&broken, AvifEncoder::Libaom, Tune::Iq).is_err());
        assert!(jpeg_bytes(b"RIFF0000WEBP").is_err() && webp_bytes(b"RIFF0000WEBP").is_err());
        assert!(avif_bytes(b"RIFF0000WEBP", AvifEncoder::Libaom, Tune::Iq).is_err());
    }
}
