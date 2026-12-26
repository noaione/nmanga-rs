//! Images that are only printed with black ink, but are stored with all four.
//!
//! `hayro` shows full black ink as it is on paper, which is a dark gray with a bit of color. It does
//! not give the ink of an image, so that is found by the colors that it makes of every amount.
//!
//! shortcut: only without a color profile, as the colors of one are not known here.

use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};

use hayro::hayro_interpret::{ImageData, InterpreterSettings};
use hayro::hayro_syntax::Pdf as Reader;

use super::render::only_image;

/// The color for every amount of black ink, from none to full.
static COLORS: LazyLock<Option<Vec<[u8; 3]>>> = LazyLock::new(|| {
    let mut image = String::new();
    for ink in 0..=255 {
        let _ = write!(image, "000000{ink:02x}");
    }
    let content = "q 256 0 0 1 0 0 cm /I Do Q";
    let file = format!(
        "%PDF-1.4\n\
         1 0 obj\n<</Type /Catalog /Pages 2 0 R>>\nendobj\n\
         2 0 obj\n<</Type /Pages /Count 1 /Kids [3 0 R]>>\nendobj\n\
         3 0 obj\n<</Type /Page /Parent 2 0 R /MediaBox [0 0 256 1] /Contents 4 0 R \
         /Resources <</XObject <</I 5 0 R>>>>>>\nendobj\n\
         4 0 obj\n<</Length {}>>\nstream\n{content}\nendstream\nendobj\n\
         5 0 obj\n<</Type /XObject /Subtype /Image /Width 256 /Height 1 /BitsPerComponent 8 \
         /ColorSpace /DeviceCMYK /Filter /ASCIIHexDecode /Length {}>>\nstream\n{image}>\nendstream\n\
         endobj\ntrailer\n<</Root 1 0 R>>\n",
        content.len(),
        image.len() + 1,
    );
    let reader = Reader::new(Arc::new(file.into_bytes())).ok()?;
    let page = reader.pages().first()?;
    match only_image(page, None, &InterpreterSettings::default())? {
        ImageData::Rgb(rgb) if (rgb.width, rgb.height) == (256, 1) => {
            Some(rgb.data.as_chunks::<3>().0.to_vec())
        }
        _ => None,
    }
});

/// The pixels in gray, with full ink as black. None if any of them has other inks.
pub(super) fn black(bytes: &[u8]) -> Option<Vec<u8>> {
    /// JPEG changes them a bit.
    const CLOSE: u8 = 2;
    let inks = COLORS.as_ref()?;
    let apart = |a: &[u8; 3], b: &[u8; 3]| {
        let sides = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b));
        sides.fold(0, u8::max)
    };
    // Only a few have about the same green.
    let of_green: Vec<Vec<(u8, [u8; 3])>> = (0..=255u8)
        .map(|green| {
            let inks = (0..=255u8).rev().zip(inks.iter().copied());
            inks.filter(|(_, color)| color[1].abs_diff(green) <= CLOSE)
                .collect()
        })
        .collect();
    // Most pixels are like the one before.
    let mut last = ([255; 3], 255);
    let (colors, _) = bytes.as_chunks::<3>();
    colors
        .iter()
        .map(|color| {
            if *color != last.0 {
                let near = of_green[usize::from(color[1])].iter();
                let near = near.map(|(gray, ink)| (apart(ink, color), *gray));
                let (_, gray) = near.min().filter(|&(apart, _)| apart <= CLOSE)?;
                last = (*color, gray);
            }
            Some(last.1)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_amount_of_ink_is_found() {
        let colors = COLORS.as_ref().unwrap();
        assert_eq!(colors[0], [255; 3]);
        assert!(colors[255][0] > 20);
        let grays = black(colors.as_flattened()).unwrap();
        assert_eq!((grays[0], grays[255]), (255, 0));
        // Some have the same color as the next one.
        let mut both = (0..=255u8).rev().zip(grays);
        assert!(both.all(|(right, gray)| right.abs_diff(gray) <= 1));
        // Darker than black ink alone can be.
        assert_eq!(black(&[0; 3]), None);
        assert_eq!(black(&[255, 200, 200]), None);
    }
}
