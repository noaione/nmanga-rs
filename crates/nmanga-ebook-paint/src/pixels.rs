//! What this crate needs from the image library of whoever uses it, and the pixels it gives back.

use std::any::Any;
use std::sync::Arc;

/// Reads and resizes the images of a book. Why something fails is only shown.
pub trait Images: Send + Sync {
    /// Reads the image that a file is, such as a JPEG. An SVG never gets here.
    fn open(&self, data: Vec<u8>) -> Result<Arc<dyn Picture>, String>;

    /// Makes an image as large as `size`. Its colors must not mix with those of clear pixels.
    fn resize(&self, pixels: Pixels, size: (u32, u32)) -> Result<Pixels, String>;
}

/// An image of a book. It only has to be decoded once its pixels are needed, as many never are.
///
/// One that is all of a page is given back in [`Page::under`](crate::Page::under). As it is [`Any`],
/// `<dyn Any>::downcast_ref` makes it what [`Images::open`] made.
pub trait Picture: Any + Send + Sync {
    fn size(&self) -> (u32, u32);
    /// Whether something behind it could be seen.
    fn has_alpha(&self) -> bool;
    fn pixels(&self) -> Result<Pixels, String>;
}

/// 8 bits of red, green, blue and alpha for each pixel, from the left to the right and then down. The
/// colors are not multiplied with alpha.
#[derive(Debug, Clone, PartialEq)]
pub struct Pixels {
    pub data: Vec<u8>,
    pub size: (u32, u32),
}

/// An image without alpha that is under the pixels of a page.
#[derive(Debug, Clone, Copy)]
pub struct Under<'a> {
    /// 8 bits for each channel of as many pixels as the page has.
    pub data: &'a [u8],
    /// 1 for gray, or 3 for red, green and blue.
    pub channels: usize,
}

/// A page without alpha, in gray if nothing on it has a color.
#[derive(Debug, Clone, PartialEq)]
pub struct Flat {
    pub data: Vec<u8>,
    /// 1 for gray, or 3 for red, green and blue.
    pub channels: usize,
}

impl Pixels {
    /// Puts the pixels on an image, or on white, in the memory that they are in already.
    ///
    /// With `is_png` there is a byte that is 0 in front of each row, where a PNG has its filter.
    ///
    /// # Panics
    ///
    /// If `under` does not have as many pixels.
    pub fn flat(self, under: Option<Under>, is_png: bool) -> Flat {
        let Self { mut data, size } = self;
        let (width, height) = (size.0 as usize, size.1 as usize);
        let of_under = under.map_or(1, |under| under.channels);
        if let Some(under) = under {
            assert_eq!(under.data.len(), width * height * of_under, "another size");
        }
        let channels = if of_under == 3 || has_color(&data, width) {
            3
        } else {
            1
        };
        let mut line = vec![0; width * 4];
        let gap = usize::from(is_png);
        // A row gets shorter by a byte for each pixel, so the one in front of it always fits, and nothing
        // gets where a row is that is not read yet.
        let long = gap + width * channels;
        for row in 0..height {
            line.copy_from_slice(&data[row * width * 4..][..width * 4]);
            let to = &mut data[row * long..][..long];
            to[..gap].fill(0);
            let to = &mut to[gap..];
            let old = under.map(|under| {
                let long = width * of_under;
                &under.data[row * long..][..long]
            });
            match (old, of_under, channels) {
                (Some(old), 3, _) => put::<3>(&line, old.as_chunks().0.iter().copied(), to),
                (Some(old), _, 3) => put::<3>(&line, old.iter().map(|&gray| [gray; 3]), to),
                (Some(old), ..) => put::<1>(&line, old.iter().map(|&gray| [gray]), to),
                (None, _, 3) => put::<3>(&line, std::iter::repeat([255; 3]), to),
                (None, ..) => put::<1>(&line, std::iter::repeat([255]), to),
            }
        }
        data.truncate(height * long);
        Flat { data, channels }
    }

    /// The pixels on white, which stay as they are too.
    pub fn on_white(&self) -> Flat {
        let width = self.size.0 as usize;
        let channels = if has_color(&self.data, width) { 3 } else { 1 };
        let mut data = vec![0; self.data.len() / 4 * channels];
        let rows = self.data.chunks(width * 4);
        for (line, to) in rows.zip(data.chunks_mut(width * channels)) {
            match channels {
                3 => put::<3>(line, std::iter::repeat([255; 3]), to),
                _ => put::<1>(line, std::iter::repeat([255]), to),
            }
        }
        Flat { data, channels }
    }
}

/// Puts a row of pixels with alpha on `old`.
fn put<const N: usize>(line: &[u8], old: impl Iterator<Item = [u8; N]>, to: &mut [u8]) {
    let (pixels, to) = (line.as_chunks::<4>().0, to.as_chunks_mut::<N>().0);
    // Most rows are all paper or have nothing on them, and each of these loops is fast.
    let (all, any) = pixels.iter().fold((255, 0), |(all, any), pixel| {
        (all & pixel[3], any | pixel[3])
    });
    if all == 255 {
        for (new, to) in pixels.iter().zip(to) {
            *to = std::array::from_fn(|at| new[at]);
        }
        return;
    }
    if any == 0 {
        old.zip(to).for_each(|(old, to)| *to = old);
        return;
    }
    for ((new, old), to) in pixels.iter().zip(old).zip(to) {
        // Few are between the two.
        *to = match new[3] {
            0 => old,
            255 => std::array::from_fn(|at| new[at]),
            alpha => std::array::from_fn(|at| {
                let (new, old) = (f32::from(new[at]), f32::from(old[at]));
                (old + (new - old) * (f32::from(alpha) / 255.0)).round() as u8
            }),
        };
    }
}

/// Whether something that can be seen is not gray.
fn has_color(data: &[u8], width: usize) -> bool {
    data.chunks(width * 4).any(|row| {
        // All of a row at once, which is faster than to stop at the first one.
        let pixels = row.as_chunks::<4>().0.iter();
        let colored = |&[r, g, b, a]: &[u8; 4]| u8::from(a > 0) & u8::from((r ^ g) | (g ^ b) != 0);
        pixels.fold(0, |all, pixel| all | colored(pixel)) > 0
    })
}

/// The images of a page by where they are in the book.
pub(crate) type Loaded = (String, Arc<dyn Picture>);

/// An image that this crate made itself.
pub(crate) struct Drawn(pub Pixels);

impl Picture for Drawn {
    fn size(&self) -> (u32, u32) {
        self.0.size
    }

    fn has_alpha(&self) -> bool {
        true
    }

    fn pixels(&self) -> Result<Pixels, String> {
        Ok(self.0.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_put_together_where_it_is() {
        let clear = [9, 8, 7, 0];
        let half = [0, 0, 0, 128];
        let flat = |pixels: [[u8; 4]; 4], under: Option<(&[u8], usize)>, is_png| {
            let (data, size) = (pixels.concat(), (2, 2));
            let under = under.map(|(data, channels)| Under { data, channels });
            let Flat { data, channels } = Pixels { data, size }.flat(under, is_png);
            (data, channels)
        };
        let (black, red) = ([0, 0, 0, 255], [255, 0, 0, 255]);

        // The color of what cannot be seen does not count.
        let page = [black, clear, half, clear];
        assert_eq!(flat(page, None, false), (vec![0, 255, 127, 255], 1));
        assert_eq!(flat(page, None, true), (vec![0, 0, 255, 0, 127, 255], 1));
        let gray = &[10, 20, 30, 40];
        let on_gray = flat(page, Some((gray, 1)), true);
        assert_eq!(on_gray, (vec![0, 0, 20, 0, 15, 40], 1));
        for page in [page, [red, clear, half, clear]] {
            let (data, size) = (page.concat(), (2, 2));
            let Flat { data, channels } = Pixels { data, size }.on_white();
            assert_eq!((data, channels), flat(page, None, false));
        }

        let page = [red, clear, half, clear];
        let on_gray = flat(page, Some((gray, 1)), true);
        let rows = [[0, 255, 0, 0, 20, 20, 20], [0, 15, 15, 15, 40, 40, 40]];
        assert_eq!(on_gray, (rows.concat(), 3));
        let colors: Vec<u8> = (1..=12).collect();
        let on_colors = flat(page, Some((&colors, 3)), false);
        let expected = vec![255, 0, 0, 4, 5, 6, 3, 4, 4, 10, 11, 12];
        assert_eq!(on_colors, (expected, 3));
    }
}
