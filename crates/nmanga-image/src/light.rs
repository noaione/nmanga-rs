//! Making a gray page smaller, with its light averaged.
//!
//! The library turns the whole page into floats first, which is four times as large as the page and
//! takes most of the time. Here only the rows that the next one is made of are light.

use std::sync::OnceLock;

/// The most light that a pixel has. More steps would not change any of the 256 shades.
const FULL: u32 = 65535;

/// The most pixels of a block whose light fits in 32 bits, which are added up faster than 64.
pub(crate) const MOST: usize = 1 << 16;

/// The page with each block of `across` by `down` pixels as one, which are up to [`MOST`] together.
/// The size of the page has to be a multiple of that.
pub(crate) fn blocks(pixels: &[u8], width: usize, (across, down): (usize, usize)) -> Vec<u8> {
    let count = across * down;
    let light = decoded().map(|light| (light * f64::from(FULL)).round() as u32);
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
            small.extend(columns.chunks_exact(across).map(|block| {
                let white: usize = block.iter().map(|&column| usize::from(column)).sum();
                whites[white]
            }));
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

/// The page with the Mitchell-Netravali kernel. Both sides have to get smaller.
pub(crate) fn mitchell(pixels: &[u8], from: (usize, usize), to: (usize, usize)) -> Vec<u8> {
    /// So many floats are added up at once.
    const LANES: usize = 4;
    let light = decoded().map(|light| light as f32);
    let (across, down) = (weights(from.0, to.0), weights(from.1, to.1));
    let longest = |sides: &[(usize, Vec<f32>)]| {
        let lengths = sides.iter().map(|(_, weights)| weights.len());
        lengths.max().unwrap_or(1)
    };
    // All of them get the same length, for which there are zeros after the row too.
    let taps = longest(&across).next_multiple_of(LANES);
    let mut across_weights = Vec::with_capacity(across.len() * taps);
    for (_, weights) in &across {
        across_weights.extend(weights);
        across_weights.resize(across_weights.len().next_multiple_of(taps), 0.0);
    }
    let encoded = encoded();
    let kept = longest(&down);
    let mut rows = vec![0f32; kept * from.0];
    let mut read = 0;
    let mut mixed = vec![0f32; from.0 + taps];
    let mut small = Vec::with_capacity(to.0 * to.1);
    for (first, weights) in &down {
        while read < first + weights.len() {
            let row = &mut rows[read % kept * from.0..][..from.0];
            for (light_of, &pixel) in row.iter_mut().zip(&pixels[read * from.0..]) {
                *light_of = light[usize::from(pixel)];
            }
            read += 1;
        }
        let mixed_row = &mut mixed[..from.0];
        mixed_row.fill(0.0);
        for (at, weight) in weights.iter().enumerate() {
            let row = &rows[(first + at) % kept * from.0..][..from.0];
            for (sum, light) in mixed_row.iter_mut().zip(row) {
                *sum += light * weight;
            }
        }
        let places = across.iter().zip(across_weights.chunks_exact(taps));
        small.extend(places.map(|((first, _), weights)| {
            let (light, _) = mixed[*first..][..taps].as_chunks::<LANES>();
            let mut sums = [0f32; LANES];
            for (light, weights) in light.iter().zip(weights.as_chunks::<LANES>().0) {
                for lane in 0..LANES {
                    sums[lane] += light[lane] * weights[lane];
                }
            }
            let light = sums.iter().sum::<f32>().clamp(0.0, 1.0);
            encoded[(light * FULL as f32 + 0.5) as usize]
        }));
    }
    small
}

/// For each pixel of a side that gets smaller: the first one it is made of, and how much of that and
/// the ones after it.
fn weights(from: usize, to: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = from as f64 / to as f64;
    (0..to)
        .map(|at| {
            let middle = (at as f64 + 0.5) * scale;
            let first = (middle - 2.0 * scale).max(0.0) as usize;
            let last = ((middle + 2.0 * scale).ceil() as usize).min(from);
            let kernel = |at: usize| kernel((at as f64 + 0.5 - middle) / scale);
            let sum: f64 = (first..last).map(kernel).sum();
            let weights = (first..last).map(|at| (kernel(at) / sum) as f32);
            (first, weights.collect())
        })
        .collect()
}

/// Mitchell and Netravali, "Reconstruction Filters in Computer Graphics", with B and C as 1/3.
fn kernel(x: f64) -> f64 {
    let x = x.abs();
    if x < 1.0 {
        (7.0 * x * x * x - 12.0 * x * x + 16.0 / 3.0) / 6.0
    } else if x < 2.0 {
        (-7.0 / 3.0 * x * x * x + 12.0 * x * x - 20.0 * x + 32.0 / 3.0) / 6.0
    } else {
        0.0
    }
}

/// How much light each shade of sRGB is, from 0 to 1.
fn decoded() -> [f64; 256] {
    std::array::from_fn(|shade| {
        let shade = shade as f64 / 255.0;
        if shade <= 0.040_45 {
            shade / 12.92
        } else {
            ((shade + 0.055) / 1.055).powf(2.4)
        }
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
fn encoded() -> &'static [u8] {
    static SHADES: OnceLock<Vec<u8>> = OnceLock::new();
    SHADES.get_or_init(|| {
        let light = (0..=FULL).map(|light| f64::from(light) / f64::from(FULL));
        light.map(encode).collect()
    })
}
