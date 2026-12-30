//! Mixing gray pixels by their light, as mixing their shades makes a page darker.
//!
//! The library makes a page smaller to any size that way. For whole blocks, counting the white pixels takes
//! half as long.

use std::sync::OnceLock;

/// The most light that a pixel has. More steps would not change any of the 256 shades.
pub const FULL: u32 = 65535;

/// The most pixels of a block whose light fits in 32 bits, which are added up faster than 64.
pub(crate) const MOST: usize = 1 << 16;

/// The page with each block of `across` by `down` pixels as one, which are up to [`MOST`] together.
/// The size of the page has to be a multiple of that.
pub(crate) fn blocks(pixels: &[u8], width: usize, (across, down): (usize, usize)) -> Vec<u8> {
    let count = across * down;
    let light = decoded();
    // Of a block with so many white pixels, and else black ones.
    let whites: Vec<u8> = (0..=count)
        .map(|white| encode(white as f64 / count as f64))
        .collect();
    let encoded = encoded();
    let mut columns = vec![0u8; width];
    let mut sums = vec![0u32; width / across];
    let mut small = Vec::with_capacity(pixels.len() / count);
    for rows in pixels.chunks_exact(width * down) {
        // Counting is much faster than looking up each pixel, and most rows of a scan have only
        // black and white. That is 0 and 255, so adding 1 leaves nothing but the last bit.
        let others = rows
            .iter()
            .fold(0, |bits, pixel| bits | (pixel.wrapping_add(1) & 0xFE));
        if others == 0 && down <= usize::from(u8::MAX) {
            columns.fill(0);
            for row in rows.chunks_exact(width) {
                for (column, pixel) in columns.iter_mut().zip(row) {
                    *column += pixel & 1;
                }
            }
            let white = |block: &[u8]| {
                let white: usize = block.iter().map(|&column| usize::from(column)).sum();
                whites[white]
            };
            // From 1200 to 600 DPI is the usual one, and knowing its size makes it much faster.
            if across == 2 {
                let (blocks, _) = columns.as_chunks::<2>();
                small.extend(blocks.iter().map(|block| white(block)));
            } else {
                small.extend(columns.chunks_exact(across).map(white));
            }
        } else {
            sums.fill(0);
            for row in rows.chunks_exact(width) {
                for (sum, block) in sums.iter_mut().zip(row.chunks_exact(across)) {
                    *sum += block
                        .iter()
                        .map(|&pixel| light[usize::from(pixel)])
                        .sum::<u32>();
                }
            }
            let shades = sums
                .iter()
                .map(|&sum| (sum as usize + count / 2) / count)
                .map(|light| encoded[light]);
            small.extend(shades);
        }
    }
    small
}

/// How much light each shade of sRGB is, up to [`FULL`].
pub fn decoded() -> [u32; 256] {
    std::array::from_fn(|shade| {
        let shade = shade as f64 / 255.0;
        let light = if shade <= 0.040_45 {
            shade / 12.92
        } else {
            ((shade + 0.055) / 1.055).powf(2.4)
        };
        (light * f64::from(FULL)).round() as u32
    })
}

fn encode(light: f64) -> u8 {
    let shade = if light <= 0.003_130_8 {
        light * 12.92
    } else {
        1.055 * light.powf(1.0 / 2.4) - 0.055
    };
    (shade * 255.0).round() as u8
}

/// The shade for each amount of light, up to [`FULL`].
pub fn encoded() -> &'static [u8] {
    static SHADES: OnceLock<Vec<u8>> = OnceLock::new();
    SHADES.get_or_init(|| {
        let light = (0..=FULL).map(|light| f64::from(light) / f64::from(FULL));
        light.map(encode).collect()
    })
}
