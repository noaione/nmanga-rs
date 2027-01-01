//! Whether a page is in color, from `ogsov.py`.

pub use mangacolor::Model;
use mangacolor::Prediction;

use crate::codec::{Image, ImageError, eight_bits, looks_gray};

/// Whether the image is in color, and how sure `model` is of that, from 0 to 100.
///
/// An image whose channels are all the same is not in color, and neither is asked of the model.
/// Without a model, every other image is in color.
pub fn detect(image: &Image, model: Option<&Model>) -> Result<(bool, Option<f64>), ImageError> {
    if looks_gray(image)? {
        return Ok((false, None));
    }
    let Some(model) = model else {
        return Ok((true, None));
    };
    let image = eight_bits(image, false)?;
    let (width, height) = image.size();
    let prediction = model
        .detect(&image.tobytes()?, width as usize, height as usize, 3)
        .map_err(|error| ImageError::Color(error.to_string()))?;
    let (color, confidence) = match prediction {
        Prediction::Ogsov(prediction) => (prediction.is_color, prediction.confidence),
        Prediction::Ogsox(prediction) => (prediction.is_color, prediction.confidence),
        Prediction::OgsoxV2(prediction) => (prediction.is_color, prediction.confidence),
    };
    Ok((color, Some(confidence)))
}

#[cfg(test)]
mod tests {
    use lukisan::png::PngFormat;

    use super::*;
    use crate::codec::open_bytes;
    use crate::codec::tests::page;

    #[test]
    fn without_a_model_any_difference_between_channels_is_color() {
        let color = |format, tint: u8| {
            let data = page(format, (40, 40), |x, y, channel| {
                // One pixel differs in one channel.
                100 + if (x, y, channel) == (7, 9, 2) {
                    tint
                } else {
                    0
                }
            });
            detect(&open_bytes(data).unwrap(), None).unwrap().0
        };
        for format in [PngFormat::Rgb, PngFormat::Rgba] {
            assert!(!color(format, 0));
            assert!(color(format, 1));
        }
        assert!(!color(PngFormat::Gray, 0));
    }

    #[test]
    fn a_page_stored_in_gray_is_not_decoded() {
        let cut = |format| {
            let mut data = page(format, (40, 40), |x, y, _| (x * y) as u8);
            data.truncate(data.len() / 2);
            detect(&open_bytes(data).unwrap(), None)
        };
        assert!(!cut(PngFormat::Gray).unwrap().0);
        assert!(cut(PngFormat::Rgb).is_err());
    }
}
