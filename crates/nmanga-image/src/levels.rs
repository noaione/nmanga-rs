//! Find the ink and the paper of a page and stretch the shades between them, from `autolevel.py`.
//!
//! Every shade is from 0 to 255, also for images with more bits.

use gambaran::convert::{Space, Target};
use gambaran::edit::{LutInput, Samples};
use mangafilters::book_peak::{BookOptions, BookPage, consensus};
use mangafilters::levels::{automatic_gamma, levels_lut, levels_lut_u16, percent_black};
use mangafilters::{median, peaks};

pub use mangafilters::peaks::{PeakOptions, PeakResult};

use crate::codec::{Image, ImageError, common_samples, eight_bits, is_stored_gray, to_gray};

/// The black of a page has to be between these for the page to be leveled by it.
const LOWER_LIMIT: u8 = 8;
const UPPER_LIMIT: u8 = 55;

/// What [`measure`] finds in a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagePeaks {
    pub peaks: PeakResult,
    /// The darkest shade, without lone specks.
    pub darkest: u16,
}

/// The shades that become black and white, and the gamma in between.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levels {
    pub black: u8,
    pub white: u8,
    pub gamma: f64,
}

/// How [`by_book`] corrects and compares the black of the pages.
#[derive(Debug, Clone, Copy)]
pub struct BookPolicy {
    /// Added to the black of every page.
    pub offset: i64,
    /// A page whose black is more than this above that of the book was measured at a dark tone.
    pub tolerance: u8,
}

/// Find the black and white of a page.
pub fn measure(image: &Image, options: &PeakOptions) -> Result<PagePeaks, ImageError> {
    let gray = is_stored_gray(image);
    // With 8 bits for every page, the pages of a book can be compared.
    let image = eight_bits(image, gray)?;
    let (width, height) = (image.width() as usize, image.height() as usize);
    let data = image.tobytes()?;
    let histogram = if gray {
        median::from_plane(&data, width, width, height)
    } else {
        median::from_rgb_interleaved(&data, width * 3, width, height)
    };
    let histogram = histogram.ok_or(ImageError::Count)?;
    let darkest = histogram.counts().iter().position(|&count| count != 0);
    Ok(PagePeaks {
        peaks: peaks::find_local_peak(&histogram, options),
        darkest: darkest.map_or(255, |shade| shade as u16),
    })
}

impl Levels {
    /// The levels for what was found, or `None` if they would change nothing or the black is too
    /// light to be one. `offset` corrects the black, but not the gamma that comes from it.
    pub fn new(peaks: PeakResult, offset: i64) -> Option<Self> {
        if peaks.black == 0 && peaks.white >= 255 {
            return None;
        }
        Some(Self {
            black: black_point(peaks, offset),
            white: peaks.white.min(255) as u8,
            gamma: gamma(peaks)?,
        })
    }
}

/// The black that was found with `offset` added to it, if there was any.
pub fn black_point(peaks: PeakResult, offset: i64) -> u8 {
    // A black that is not `black_found` is only rare, but at 0 there was none at all.
    let any = peaks.black_found || peaks.black > 0;
    let offset = if any { offset } else { 0 };
    (i64::from(peaks.black) + offset).clamp(0, 255) as u8
}

/// The gamma for the black that was found. There is none for a black in the lighter half.
pub fn gamma(peaks: PeakResult) -> Option<f64> {
    automatic_gamma(u8::try_from(peaks.black).ok()?)
}

/// The black that most pages share if there is one, and the levels of every page. A page without a
/// usable black of its own gets that of the book, and `None` leaves a page as it is.
pub fn by_book(pages: &[PagePeaks], policy: BookPolicy) -> (Option<u16>, Vec<Option<Levels>>) {
    let options = BookOptions {
        lower: LOWER_LIMIT.into(),
        upper: UPPER_LIMIT.into(),
        offset: policy.offset,
        tolerance: policy.tolerance.into(),
    };
    let pages: Vec<BookPage> = pages
        .iter()
        .map(|page| BookPage {
            peaks: page.peaks,
            has_dark: page.darkest <= UPPER_LIMIT.into(),
        })
        .collect();
    let shared = consensus(&pages, options);
    let levels = pages.iter().map(|page| {
        let result = options.resolve(*page, shared);
        Levels::new(result.peaks, policy.offset).filter(|_| result.eligible)
    });
    (shared, levels.collect())
}

/// The levels of every page of a book. With a `tolerance` the pages are compared as [`by_book`]
/// does, and without one each page only goes by its own black.
pub fn of_pages(
    pages: &[PagePeaks],
    offset: i64,
    tolerance: Option<u8>,
) -> (Option<u16>, Vec<Option<Levels>>) {
    match tolerance {
        Some(tolerance) => by_book(pages, BookPolicy { offset, tolerance }),
        None => {
            let own = |page: &PagePeaks| Levels::new(page.peaks, offset);
            (None, pages.iter().map(own).collect())
        }
    }
}

/// A page as `autolevel2` changes it: in gray unless its colors are to be kept, and leveled if it
/// has levels.
pub fn level(
    image: &Image,
    levels: Option<Levels>,
    keep_colorspace: bool,
) -> Result<Image, ImageError> {
    let mut image = image.clone();
    if levels.is_none() || !keep_colorspace {
        image = to_gray(&image)?;
    }
    match levels {
        Some(levels) => apply(&image, levels),
        None => Ok(image),
    }
}

/// Stretch the shades of an image. A palette keeps its order, and alpha stays as it is.
pub fn apply(image: &Image, levels: Levels) -> Result<Image, ImageError> {
    let layout = image.layout();
    let image = match layout.space {
        Space::Gray | Space::Rgb | Space::Palette => image.clone(),
        _ => image.convert(Target {
            space: Some(Space::Rgb),
            alpha: Some(layout.alpha),
            ..Target::default()
        })?,
    };
    let edit = |error: String| ImageError::Edit(error);
    let Levels {
        black,
        white,
        gamma,
    } = levels;
    let shades = || {
        levels_lut(percent_black(black.into()), white.into(), gamma)
            .map_err(|error| edit(error.message().to_owned()))
    };

    if let Some(palette) = image.palette()? {
        let shades = shades()?;
        let channels = palette.width as usize;
        let mut colors = palette.data.to_vec();
        for color in colors.chunks_exact_mut(channels) {
            for sample in &mut color[..3] {
                *sample = shades[usize::from(*sample)];
            }
        }
        let shape = vec![palette.height as usize, channels];
        return image
            .with_palette((Samples::U8(colors), shape))
            .map_err(|error| edit(error.to_string()));
    }

    let image = common_samples(&image, Some(16))?;
    let table = if image.layout().depth == 16 {
        let deep = |shade: u8| u16::from(shade) * 257;
        levels_lut_u16(deep(black), deep(white), gamma, u16::MAX)
            .map_err(|error| edit(error.message().to_owned()))?
            .into_iter()
            .map(f32::from)
            .collect()
    } else {
        shades()?.into_iter().map(f32::from).collect()
    };
    image
        .lut(LutInput::List(table))
        .map_err(|error| edit(error.to_string()))
}

#[cfg(test)]
mod tests {
    use lukisan::png::{PngFormat, PngOptions};

    use super::*;
    use crate::codec::tests::{page, pixels};
    use crate::codec::{encode_png, open_bytes};

    /// The defaults of the commands.
    const OPTIONS: PeakOptions = PeakOptions {
        upper_limit: 64,
        peak_percentage: Some(0.25),
        peak_prominence: None,
        skip_white: false,
    };
    const POLICY: BookPolicy = BookPolicy {
        offset: 0,
        tolerance: 6,
    };

    /// A page whose upper third is ink and the rest paper.
    fn inked(format: PngFormat, ink: u8, paper: u8) -> Image {
        let alpha = |channel| matches!((format, channel), (PngFormat::Rgba, 3));
        let sample = |_, y, channel| match (alpha(channel), y < 10) {
            (true, _) => 90,
            (_, true) => ink,
            (_, false) => paper,
        };
        open_bytes(page(format, (20, 30), sample)).unwrap()
    }

    fn found(image: &Image, options: &PeakOptions) -> (u16, u16) {
        let peaks = measure(image, options).unwrap().peaks;
        (peaks.black, peaks.white)
    }

    #[test]
    fn the_tallest_peaks_are_found() {
        for (ink, paper) in [(15, 240), (0, 255), (8, 200)] {
            for format in [PngFormat::Gray, PngFormat::Rgb, PngFormat::Rgba] {
                let image = inked(format, ink, paper);
                assert_eq!(found(&image, &OPTIONS), (ink.into(), paper.into()));
                assert_eq!(measure(&image, &OPTIONS).unwrap().darkest, u16::from(ink));
            }
        }
        let skip_white = PeakOptions {
            skip_white: true,
            ..OPTIONS
        };
        assert_eq!(
            found(&inked(PngFormat::Gray, 15, 240), &skip_white),
            (15, 255)
        );
    }

    fn leveled(image: &Image) -> Image {
        let levels = Levels::new(measure(image, &OPTIONS).unwrap().peaks, 0).unwrap();
        assert_eq!((levels.black, levels.white, levels.gamma), (15, 240, 1.09));
        // What was made has to fit in a file too.
        open_bytes(encode_png(&apply(image, levels).unwrap()).unwrap()).unwrap()
    }

    #[test]
    fn levels_stretch_to_black_and_white() {
        let gray = leveled(&inked(PngFormat::Gray, 15, 240));
        assert_eq!((gray.mode(), pixels(&gray)[0]), ("L", 0));
        assert_eq!(pixels(&gray)[599], 255);

        let color = leveled(&inked(PngFormat::Rgba, 15, 240));
        assert_eq!(pixels(&color)[..4], [0, 0, 0, 90]);
        assert_eq!(pixels(&color)[599 * 4..], [255, 255, 255, 90]);
    }

    #[test]
    fn a_palette_is_leveled_through_its_colors() {
        let options = PngOptions {
            format: PngFormat::Indexed,
            bit_depth: 2,
            palette: Some(vec![240, 240, 240, 15, 15, 15]),
            transparency: Some(vec![255, 128]),
            ..PngOptions::default()
        };
        let indices: Vec<u8> = (0..600).map(|at| u8::from(at < 200)).collect();
        let data = lukisan::encode_png(indices.as_slice(), 20, 30, &options).unwrap();
        let image = leveled(&open_bytes(data).unwrap());
        assert_eq!((image.mode(), pixels(&image)), ("P", indices));
        let palette = image.palette().unwrap().unwrap();
        assert_eq!(palette.data[..8], [255, 255, 255, 255, 0, 0, 0, 128]);
    }

    #[test]
    fn deep_pages_are_measured_like_the_others_and_stay_deep() {
        let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
        let samples: Vec<u16> = (0..600)
            .map(|at| if at < 200 { 15 * 257 } else { 240 * 257 })
            .collect();
        let data = lukisan::encode_png(samples.as_slice(), 20, 30, &options).unwrap();
        let image = leveled(&open_bytes(data).unwrap());
        assert_eq!(image.bit_depth(), 16);
        let gray = pixels(&image);
        assert_eq!((&gray[..2], &gray[1198..]), (&[0, 0][..], &[255, 255][..]));
        assert_eq!(to_gray(&image).unwrap().bit_depth(), 16);
    }

    fn peaks(black: u16) -> PagePeaks {
        PagePeaks {
            peaks: PeakResult {
                black,
                white: 255,
                black_found: true,
                white_found: true,
            },
            darkest: black,
        }
    }

    fn blacks(pages: &[PagePeaks], policy: BookPolicy) -> (Option<u16>, Vec<Option<u8>>) {
        let (shared, levels) = by_book(pages, policy);
        let black = |levels: Option<Levels>| levels.map(|levels| levels.black);
        (shared, levels.into_iter().map(black).collect())
    }

    #[test]
    fn a_dark_tone_is_leveled_by_the_book() {
        let mut nothing_dark = peaks(44);
        nothing_dark.darkest = 60;
        let mut nothing_found = peaks(0);
        nothing_found.peaks.black_found = false;
        let pages = [
            peaks(30),
            peaks(30),
            peaks(30),
            peaks(30),
            peaks(30),
            peaks(44),
            nothing_dark,
            peaks(9),
            peaks(8),
            nothing_found,
        ];
        let expected = [
            Some(30),
            Some(30),
            Some(30),
            Some(30),
            Some(30),
            // More than the tolerance above the book.
            Some(30),
            None,
            Some(9),
            // Black already.
            None,
            Some(30),
        ];
        assert_eq!(blacks(&pages, POLICY), (Some(30), expected.to_vec()));
    }

    #[test]
    fn a_book_needs_a_majority_inside_the_limits() {
        let shared = |blacks: &[u16], offset| {
            let pages: Vec<_> = blacks.iter().copied().map(peaks).collect();
            by_book(&pages, BookPolicy { offset, ..POLICY }).0
        };
        assert_eq!(shared(&[30, 30, 30, 5, 60], 0), Some(30));
        assert_eq!(shared(&[30, 40], 0), None);
        assert_eq!(shared(&[60, 60], 0), None);
        assert_eq!(shared(&[60, 60], -6), Some(60));
    }

    #[test]
    fn an_offset_moves_only_a_black_that_was_found() {
        let level = |black, white, black_found, offset| {
            let peaks = PeakResult {
                black,
                white,
                black_found,
                white_found: true,
            };
            Levels::new(peaks, offset).map(|levels| (levels.black, levels.gamma))
        };
        assert_eq!(level(20, 255, true, 4), Some((24, 1.13)));
        assert_eq!(level(20, 255, true, -30), Some((0, 1.13)));
        assert_eq!(level(0, 240, false, 4), Some((0, 1.0)));
        assert_eq!(level(0, 255, true, 4), None);
        assert_eq!(level(150, 255, true, 0), None);
    }
}
