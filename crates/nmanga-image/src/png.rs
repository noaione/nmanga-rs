//! Writes pages that were drawn as PNG. That takes less time than with `lukisan`, which is for all images,
//! as `libdeflate` compresses all of a page at once, and none of its pixels are copied.

use std::borrow::Cow;

use gambaran::Image;
use libdeflater::{CompressionLvl, Compressor};
use png::{BitDepth, ColorType, Encoder, Info, chunk};

use crate::codec::ImageError;

/// The filter that takes the colors to the left and above into account.
const PAETH: u8 = 4;

/// Keeps what it needs from page to page.
pub struct PngWriter {
    /// For text, which gets smaller without a filter. More than this level only takes longer.
    text: Compressor,
    /// For art.
    art: Compressor,
    packed: Vec<u8>,
    line: Vec<u8>,
}

impl Default for PngWriter {
    fn default() -> Self {
        let level = |level| CompressionLvl::new(level).unwrap_or_default();
        Self {
            text: Compressor::new(level(4)),
            art: Compressor::new(level(6)),
            packed: Vec::new(),
            line: Vec::new(),
        }
    }
}

impl PngWriter {
    /// The PNG for `rows` of 8 bits in gray or RGB, each of them after a byte that is 0. They are
    /// filtered where they are. `from` has the color profile and EXIF data, if the page has the pixels
    /// of an image.
    pub fn write(
        &mut self,
        rows: &mut [u8],
        (width, height): (u32, u32),
        from: Option<&Image>,
    ) -> Result<Vec<u8>, ImageError> {
        let failed = |error: String| ImageError::Encode(error);
        let long = rows.len() / (height as usize).max(1);
        let channels = match long.checked_sub(1).map(|long| long / width.max(1) as usize) {
            Some(channels @ (1 | 3))
                if rows.len() == (width as usize * channels + 1) * height as usize =>
            {
                channels
            }
            _ => return Err(failed("the rows do not have its size".into())),
        };
        let deflate = if is_flat(rows, long, channels) {
            &mut self.text
        } else {
            filter(rows, long, channels, &mut self.line);
            &mut self.art
        };
        // Nearly all pages get much smaller, so not each thread has to have room for one that does not.
        let some = rows.len() / 3;
        if self.packed.len() < some {
            self.packed = vec![0; some];
        }
        let mut size = deflate.zlib_compress(rows, &mut self.packed);
        let most = deflate.zlib_compress_bound(rows.len());
        if size.is_err() && self.packed.len() < most {
            self.packed = vec![0; most];
            size = deflate.zlib_compress(rows, &mut self.packed);
        }
        let packed = &self.packed[..size.map_err(|error| failed(error.to_string()))?];

        let color = match channels {
            1 => ColorType::Grayscale,
            _ => ColorType::Rgb,
        };
        let mut info = Info::with_size(width, height);
        info.color_type = color;
        info.bit_depth = BitDepth::Eight;
        // One for gray does not fit a page with colors on it.
        let profile = from.filter(|image| image.channels() == channels);
        let profile = profile.and_then(Image::icc_profile);
        info.icc_profile = profile.as_deref().map(Cow::Borrowed);
        let exif = from.and_then(Image::exif);

        // Next to the pixels there is little.
        let mut file = Vec::with_capacity(packed.len() + 1024);
        let written = Encoder::with_info(&mut file, info)
            .and_then(Encoder::write_header)
            .and_then(|mut writer| {
                if let Some(exif) = &exif {
                    let exif = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
                    writer.write_chunk(chunk::eXIf, exif)?;
                }
                writer.write_chunk(chunk::IDAT, packed)?;
                writer.finish()
            });
        written.map_err(|error| failed(error.to_string()))?;
        Ok(file)
    }
}

/// Whether most pixels are like the one next to them, as on a page of text. A filter only gets in the way
/// then, as the same rows are not the same anymore.
fn is_flat(rows: &[u8], long: usize, channels: usize) -> bool {
    // Some rows are enough.
    let (mut same, mut all) = (0, 0);
    for row in rows.chunks_exact(long).step_by(8) {
        let row = &row[1..];
        let pairs = row.iter().zip(&row[channels..]);
        same += pairs.map(|(a, b)| usize::from(a == b)).sum::<usize>();
        all += row.len();
    }
    same * 10 >= all * 9
}

/// Each pixel becomes the difference to what is around it, from the last one to the first, so that what is
/// around it is still there.
fn filter(rows: &mut [u8], long: usize, channels: usize, line: &mut Vec<u8>) {
    let count = rows.len() / long;
    for at in (0..count).rev() {
        let (before, row) = rows.split_at_mut(at * long);
        let row = &mut row[..long];
        line.clear();
        line.extend_from_slice(row);
        row[0] = PAETH;
        let zero;
        let above = match at {
            0 => {
                zero = vec![0; long];
                &zero[..]
            }
            _ => &before[(at - 1) * long..],
        };
        let (line, above, row) = (&line[1..], &above[1..], &mut row[1..]);
        for (to, above) in row[..channels].iter_mut().zip(above) {
            *to = to.wrapping_sub(*above);
        }
        let around = line.iter().zip(above).zip(&above[channels..]);
        let to = row[channels..].iter_mut().zip(&line[channels..]);
        for ((to, &pixel), ((&left, &corner), &above)) in to.zip(around) {
            *to = pixel.wrapping_sub(paeth(left, above, corner));
        }
    }
}

/// Whichever is the closest to `left + above - corner`.
fn paeth(left: u8, above: u8, corner: u8) -> u8 {
    let [a, b, c] = [left, above, corner].map(i16::from);
    let (to_a, to_b, to_c) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if to_a <= to_b && to_a <= to_c {
        left
    } else if to_b <= to_c {
        above
    } else {
        corner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec;

    #[test]
    fn a_page_keeps_its_pixels() {
        let mut writer = PngWriter::default();
        let (width, height) = (37, 23);
        for channels in [1, 3] {
            // One with text, one with art, and one as small as it can be.
            let art = |at: usize| (at * at / 7 + at * 31) as u8;
            let text = |at: usize| if at / 40 % 5 == 0 { 0 } else { 255 };
            for (pixels, size) in [
                (
                    (0..width * height * channels).map(art).collect(),
                    (width, height),
                ),
                (
                    (0..width * height * channels).map(text).collect(),
                    (width, height),
                ),
                (vec![7; channels], (1, 1)),
            ] {
                let pixels: Vec<u8> = pixels;
                let rows = pixels.chunks(size.0 * channels);
                let mut rows: Vec<u8> = rows
                    .flat_map(|row| [0].into_iter().chain(row.iter().copied()))
                    .collect();
                let size = (size.0 as u32, size.1 as u32);
                let png = writer.write(&mut rows, size, None).unwrap();
                let image = codec::open_bytes(png).unwrap();
                assert_eq!(image.size(), size);
                assert_eq!(codec::is_stored_gray(&image), channels == 1);
                assert_eq!(image.tobytes().unwrap(), pixels);
            }
        }
        assert!(writer.write(&mut [0; 10], (3, 2), None).is_err());
        assert!(writer.write(&mut [], (0, 0), None).is_err());
    }
}
