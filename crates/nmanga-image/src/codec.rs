//! Open images, and encode them as PNG, JPEG or JPEG XL, from `encoder.py`.

use std::io::Cursor;
use std::path::Path;

use gambaran::OpenOptions;
use gambaran::convert::{Space, Target};
use gambaran::core::decoder::Source;
use gambaran::core::error::ImgSeqError;
use gambaran::core::pixel::SampleType;
use gambaran::core::raster::Picture;
use lukisan::gambaran::GambaranImage;
use lukisan::jpegli::{JpegOptions, quality_to_distance};
use lukisan::jxl::{JxlOptions, Speed};
use lukisan::png::PngOptions;
use prasasti_gambar::{Edit, EditPlan, Group, TagSelector, Value, WriteOptions, rewrite};

pub use gambaran::Image;

/// About 2.7 gigapixels.
const MAX_PIXELS: u64 = 8 * ((1 << 30) / 3);

// The causes are in the messages, so none of them is a `source` that would be shown again.
/// Why an image could not be read, changed or encoded.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("cannot read the image: {0}")]
    Read(String),
    #[error("cannot count the shades of the image")]
    Count,
    #[error("cannot change the image: {0}")]
    Edit(String),
    #[error("cannot encode the image: {0}")]
    Encode(String),
    #[error("cannot check for color: {0}")]
    Color(String),
    #[error("cannot tell the quality: {0}")]
    Quality(String),
    #[error("{format} cannot hold {mode} pixels")]
    Unsupported {
        format: &'static str,
        mode: &'static str,
    },
    #[error("cannot write the encoder settings into the image: {0}")]
    Settings(String),
}

impl From<ImgSeqError> for ImageError {
    fn from(error: ImgSeqError) -> Self {
        Self::Read(error.to_string())
    }
}

impl From<lukisan::Error> for ImageError {
    fn from(error: lukisan::Error) -> Self {
        Self::Encode(error.to_string())
    }
}

/// How much a JPEG XL may differ from its source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JxlTarget {
    /// 1 to 100, on the scale of JPEG.
    Quality(u8),
    /// The butteraugli distance, up to 25. Zero is lossless.
    Distance(f32),
}

/// Open an image without reading its pixels yet.
pub fn open(path: &Path) -> Result<Image, ImageError> {
    open_source(Source::Path(path.to_path_buf()))
}

/// Like [`open`], for the contents of a file.
pub fn open_bytes(data: Vec<u8>) -> Result<Image, ImageError> {
    open_source(Source::Bytes {
        name: None,
        data: data.into(),
    })
}

fn open_source(source: Source) -> Result<Image, ImageError> {
    let options = OpenOptions {
        max_pixels: Some(MAX_PIXELS),
        ..OpenOptions::default()
    };
    Ok(gambaran::open(source, options)?)
}

/// Whether the image is stored in gray. One in colour that only shows gray is not.
pub fn is_stored_gray(image: &Image) -> bool {
    image.layout().space == Space::Gray
}

/// Whether the image shows no colour, by comparing its channels.
pub fn looks_gray(image: &Image) -> Result<bool, ImageError> {
    let image = without_yuv(image)?;
    let layout = image.layout();
    let (_, planes, palette) = image.plane_handles()?;
    let raster = match (layout.space, palette) {
        (Space::Gray, _) => return Ok(true),
        (Space::Palette, Some(palette)) => palette,
        (Space::Rgb, _) => planes[0].clone(),
        _ => return Ok(false),
    };
    let sample = usize::from(raster.bit_depth).div_ceil(8);
    // One entry of a palette is a row, and its channels are the columns.
    let channels = if layout.space == Space::Palette {
        raster.width as usize
    } else {
        raster.channels
    };
    Ok(raster.data.chunks_exact(channels * sample).all(|pixel| {
        let (red, rest) = pixel.split_at(sample);
        red == &rest[..sample] && red == &rest[sample..2 * sample]
    }))
}

/// Convert to gray, without alpha.
pub fn to_gray(image: &Image) -> Result<Image, ImageError> {
    if image.mode() == "L" {
        return Ok(image.clone());
    }
    Ok(image.convert(Target {
        space: Some(Space::Gray),
        alpha: Some(false),
        sample: Some(SampleType::Integer),
        ..Target::default()
    })?)
}

/// Convert to 8 bits of gray or RGB, without alpha.
pub(crate) fn eight_bits(image: &Image, gray: bool) -> Result<Image, ImageError> {
    Ok(image.convert(Target {
        space: Some(if gray { Space::Gray } else { Space::Rgb }),
        alpha: Some(false),
        depth: Some(8),
        sample: Some(SampleType::Integer),
        ..Target::default()
    })?)
}

/// Cut pixels off the sides.
pub fn chop(
    image: &Image,
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
) -> Result<Image, ImageError> {
    let (width, height) = image.size();
    let nothing_left = |size: u32, a: u32, b: u32| u64::from(a) + u64::from(b) >= u64::from(size);
    if nothing_left(width, left, right) || nothing_left(height, top, bottom) {
        return Err(ImageError::Edit(format!(
            "nothing is left of {width}x{height} pixels"
        )));
    }
    let [left, top] = [left, top].map(i64::from);
    let (right, bottom) = (
        i64::from(width) - i64::from(right),
        i64::from(height) - i64::from(bottom),
    );
    image
        .crop((left, top, right, bottom))
        .map_err(|error| ImageError::Edit(error.to_string()))
}

/// Encode as PNG. An image with a palette keeps it, and float samples become 8 bits.
pub fn encode_png(image: &Image) -> Result<Vec<u8>, ImageError> {
    if image.layout().space == Space::Palette {
        let (layout, planes, palette) = image.plane_handles()?;
        let picture = Picture {
            planes: planes.iter().map(|plane| (**plane).clone()).collect(),
            palette: palette.map(|palette| (*palette).clone()),
            cicp: layout.cicp,
            site: layout.site,
        };
        let (icc, exif) = (image.icc_profile(), image.exif());
        let image = with_metadata((&picture).into(), icc.as_deref(), exif.as_deref());
        return Ok(lukisan::gambaran::encode_png(
            image,
            &PngOptions::default(),
        )?);
    }
    let image = common_samples(&without_yuv(image)?, Some(8))?;
    if !matches!(image.layout().space, Space::Gray | Space::Rgb) {
        return Err(ImageError::Unsupported {
            format: "PNG",
            mode: image.mode(),
        });
    }
    encode(&image, |image| {
        lukisan::gambaran::encode_png(image, &PngOptions::default())
    })
}

/// Encode as JPEG, with a quality from 1 to 100. Alpha and Exif are dropped.
///
/// `search` tries every progressive script to find the smallest file.
pub fn encode_jpeg(image: &Image, quality: u8, search: bool) -> Result<Vec<u8>, ImageError> {
    let layout = image.layout();
    let space = match layout.space {
        Space::Gray | Space::Cmyk => layout.space,
        _ => Space::Rgb,
    };
    let image = if layout.space == space && !layout.alpha {
        image.clone()
    } else {
        image.convert(Target {
            space: Some(space),
            alpha: Some(false),
            ..Target::default()
        })?
    };
    let options = JpegOptions {
        quality: Some(quality),
        // As cjpegli does it.
        jfif: Some(false),
        yuv: Some(true),
        progressive_search: search.then_some(true),
        ..JpegOptions::default()
    };
    encode(&common_samples(&image, None)?, |image| {
        lukisan::gambaran::encode_jpeg(image, &options)
    })
}

/// Encode as JPEG XL, with an effort from 1 to 10 as in `cjxl`. The file says in its Exif which
/// distance and effort it was made with.
pub fn encode_jxl(
    image: &Image,
    target: JxlTarget,
    effort: u8,
    threads: usize,
) -> Result<Vec<u8>, ImageError> {
    let mut options = JxlOptions {
        speed: Some(speed(effort)),
        num_threads: Some(threads.max(1)),
        ..JxlOptions::default()
    };
    let distance = match target {
        JxlTarget::Quality(quality) => {
            options.quality = Some(quality.into());
            quality_to_distance(quality)
        }
        JxlTarget::Distance(distance) if distance <= 0.0 => {
            options.lossless = Some(true);
            0.0
        }
        JxlTarget::Distance(distance) => {
            options.distance = Some(distance);
            distance
        }
    };
    let image = without_yuv(image)?;
    let data = encode(&without_palette(&image)?, |image| {
        lukisan::gambaran::encode_jxl(image, &options)
    })?;

    let tag = |name| TagSelector::qualified(Group::Ifd0, name);
    let mut plan = EditPlan::default();
    let rounded = (f64::from(distance) * 1e4).round() / 1e4;
    plan.push(Edit::set(tag("JXLDistance"), Value::Float(rounded)));
    plan.push(Edit::set(tag("JXLEffort"), u32::from(effort)));
    let mut options = WriteOptions::default();
    // The Exif needs a container around the bare codestream.
    options.wrap_jxl_codestream = true;
    let mut stamped = Vec::with_capacity(data.len() + 512);
    rewrite(&mut Cursor::new(data), &mut stamped, &plan, &options)
        .map_err(|error| ImageError::Settings(error.to_string()))?;
    Ok(stamped)
}

/// The tier of jixel that is closest to an effort of `cjxl`.
fn speed(effort: u8) -> Speed {
    match effort {
        ..=1 => Speed::UltraFast,
        2 => Speed::Fastest,
        3 | 4 => Speed::Fast,
        5 => Speed::Medium,
        6 => Speed::MediumSlow,
        7 | 8 => Speed::Slow,
        9.. => Speed::ExtraSlow,
    }
}

/// WebP and AVIF open as YUV, which none of the encoders here take.
fn without_yuv(image: &Image) -> Result<Image, ImageError> {
    let layout = image.layout();
    if layout.space != Space::Yuv {
        return Ok(image.clone());
    }
    Ok(image.convert(Target {
        space: Some(Space::Rgb),
        alpha: Some(layout.alpha),
        ..Target::default()
    })?)
}

fn without_palette(image: &Image) -> Result<Image, ImageError> {
    if image.layout().space != Space::Palette {
        return Ok(image.clone());
    }
    Ok(image.convert(Target {
        space: Some(Space::Rgb),
        alpha: Some(image.has_alpha()),
        ..Target::default()
    })?)
}

/// Turns integers other than 8 and 16 bits into 16 bits. Float samples become `float_depth` bits
/// if there is one.
pub(crate) fn common_samples(image: &Image, float_depth: Option<u8>) -> Result<Image, ImageError> {
    let layout = image.layout();
    let depth = match (layout.sample, layout.depth) {
        (SampleType::Float, _) => float_depth,
        (SampleType::Integer, ..=8 | 16) => None,
        _ => Some(16),
    };
    let Some(depth) = depth else {
        return Ok(image.clone());
    };
    Ok(image.convert(Target {
        space: Some(layout.space),
        alpha: Some(layout.alpha),
        depth: Some(depth),
        sample: Some(SampleType::Integer),
        ..Target::default()
    })?)
}

fn encode(
    image: &Image,
    encoder: impl FnOnce(GambaranImage<'_>) -> lukisan::Result<Vec<u8>>,
) -> Result<Vec<u8>, ImageError> {
    let (layout, planes, _) = image.plane_handles()?;
    let mut source = GambaranImage::from_raster(&planes[0]).with_cmyk(layout.space == Space::Cmyk);
    if let Some(cicp) = image.cicp()? {
        source = source.with_cicp(cicp);
    }
    let (icc, exif) = (image.icc_profile(), image.exif());
    Ok(encoder(with_metadata(
        source,
        icc.as_deref(),
        exif.as_deref(),
    ))?)
}

fn with_metadata<'a>(
    mut image: GambaranImage<'a>,
    icc: Option<&'a [u8]>,
    exif: Option<&'a [u8]>,
) -> GambaranImage<'a> {
    if let Some(icc) = icc {
        image = image.with_icc_profile(icc);
    }
    if let Some(exif) = exif {
        image = image.with_exif(exif);
    }
    image
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Cursor as Bytes;

    use lukisan::png::PngFormat;
    use prasasti_gambar::{ReadOptions, read};

    use super::*;

    /// A PNG of `width` by `height` whose samples come from `sample(x, y, channel)`.
    pub(crate) fn page(
        format: PngFormat,
        (width, height): (usize, usize),
        sample: impl Fn(usize, usize, usize) -> u8,
    ) -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                data.extend((0..format.channels()).map(|channel| sample(x, y, channel)));
            }
        }
        let options = PngOptions::new(format);
        lukisan::encode_png(data.as_slice(), width, height, &options).unwrap()
    }

    fn color(x: usize, y: usize, channel: usize) -> u8 {
        (x * 9 + y * 5 + channel * 60) as u8
    }

    pub(crate) fn pixels(image: &Image) -> Vec<u8> {
        image.tobytes().unwrap()
    }

    #[test]
    fn png_keeps_every_pixel() {
        for format in [
            PngFormat::Gray,
            PngFormat::GrayAlpha,
            PngFormat::Rgb,
            PngFormat::Rgba,
        ] {
            let image = open_bytes(page(format, (16, 9), color)).unwrap();
            let again = open_bytes(encode_png(&image).unwrap()).unwrap();
            assert_eq!(again.mode(), image.mode());
            assert_eq!(again.size(), (16, 9));
            assert_eq!(pixels(&again), pixels(&image), "{format:?}");
        }
    }

    #[test]
    fn a_palette_stays_with_its_transparency() {
        let options = PngOptions {
            format: PngFormat::Indexed,
            bit_depth: 2,
            palette: Some(vec![255, 0, 0, 0, 255, 0, 0, 0, 255]),
            transparency: Some(vec![255, 0, 128]),
            ..PngOptions::default()
        };
        let indices: Vec<u8> = (0..48).map(|at| at % 3).collect();
        let data = lukisan::encode_png(indices.as_slice(), 12, 4, &options).unwrap();
        let image = open_bytes(data).unwrap();
        let again = open_bytes(encode_png(&image).unwrap()).unwrap();
        assert_eq!(again.mode(), "P");
        assert_eq!(pixels(&again), indices);
        assert_eq!(
            &pixels(&without_palette(&again).unwrap())[3..12],
            [255, 0, 255, 0, 0, 0, 0, 255, 128]
        );
        assert!(!looks_gray(&again).unwrap());
    }

    #[test]
    fn jpeg_is_progressive_and_has_no_jfif_marker() {
        let holds = |data: &[u8], marker: &[u8]| data.windows(marker.len()).any(|at| at == marker);
        for (format, mode) in [
            (PngFormat::Gray, "L"),
            (PngFormat::GrayAlpha, "L"),
            (PngFormat::Rgba, "RGB"),
        ] {
            let image = open_bytes(page(format, (64, 64), color)).unwrap();
            for search in [false, true] {
                let data = encode_jpeg(&image, 90, search).unwrap();
                assert!(data.starts_with(b"\xff\xd8"));
                assert!(holds(&data, b"\xff\xc2") && !holds(&data[..32], b"JFIF"));
                assert_eq!(open_bytes(data).unwrap().mode(), mode);
            }
        }
    }

    #[test]
    fn deep_gray_stays_gray() {
        let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
        let samples: Vec<u16> = (0..256).map(|at| at * 257).collect();
        let data = lukisan::encode_png(samples.as_slice(), 16, 16, &options).unwrap();
        let image = open_bytes(data).unwrap();
        assert!(is_stored_gray(&image) && looks_gray(&image).unwrap());
        let jpeg = encode_jpeg(&image, 90, false).unwrap();
        assert_eq!(open_bytes(jpeg).unwrap().mode(), "L");
        assert_eq!(
            pixels(&open_bytes(encode_png(&image).unwrap()).unwrap()),
            pixels(&image)
        );
    }

    #[test]
    fn jxl_says_how_it_was_made() {
        let image = open_bytes(page(PngFormat::Rgb, (16, 16), color)).unwrap();
        for (target, effort, distance) in [
            (JxlTarget::Distance(1.1), 7, 1.1),
            (JxlTarget::Distance(0.0), 4, 0.0),
            (JxlTarget::Quality(90), 5, 1.0),
        ] {
            let data = encode_jxl(&image, target, effort, 1).unwrap();
            assert!(data.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n"));
            let tags = read(&mut Bytes::new(&data), &ReadOptions::default()).unwrap();
            let tag = |name| {
                let tag = tags
                    .get(&TagSelector::qualified(Group::Ifd0, name))
                    .unwrap();
                tag.display_value().parse::<f64>().unwrap()
            };
            assert!((tag("JXLDistance") - distance).abs() < 1e-4, "{target:?}");
            assert_eq!(tag("JXLEffort"), f64::from(effort));
            let same = pixels(&open_bytes(data).unwrap()) == pixels(&image);
            assert!(same || distance > 0.0);
        }
    }

    #[test]
    fn webp_and_avif_can_be_written_as_the_others() {
        let image = open_bytes(page(PngFormat::Rgb, (32, 32), color)).unwrap();
        let webp = encode(&image, |image| {
            lukisan::gambaran::encode_webp(image, &lukisan::webp::WebpOptions::default())
        });
        let avif = encode(&image, |image| {
            lukisan::gambaran::encode_libaom(image, &lukisan::libaom::LibaomOptions::default())
        });
        for data in [webp.unwrap(), avif.unwrap()] {
            let opened = open_bytes(data).unwrap();
            assert_eq!(opened.mode(), "YUV");
            for data in [
                encode_png(&opened).unwrap(),
                encode_jpeg(&opened, 90, false).unwrap(),
                encode_jxl(&opened, JxlTarget::Distance(1.0), 1, 1).unwrap(),
            ] {
                let again = open_bytes(data).unwrap();
                assert_eq!((again.mode(), again.size()), ("RGB", (32, 32)));
            }
        }
    }

    #[test]
    fn gray_and_chop() {
        let same = |x: usize, y: usize, _: usize| (x * 9 + y) as u8;
        let image = open_bytes(page(PngFormat::Rgb, (10, 8), same)).unwrap();
        assert!(!is_stored_gray(&image) && looks_gray(&image).unwrap());
        let colored = open_bytes(page(PngFormat::Rgba, (10, 8), color)).unwrap();
        assert!(!looks_gray(&colored).unwrap());
        assert_eq!(to_gray(&colored).unwrap().mode(), "L");

        let gray = to_gray(&image).unwrap();
        let chopped = chop(&gray, 1, 2, 3, 4).unwrap();
        assert_eq!(chopped.size(), (6, 2));
        assert_eq!(pixels(&chopped)[..6], [11, 20, 29, 38, 47, 56]);
        for (left, top, right, bottom) in [(5, 0, 5, 0), (0, 8, 0, 0), (u32::MAX, 0, 1, 0)] {
            assert!(chop(&gray, left, top, right, bottom).is_err());
        }
    }

    #[test]
    fn what_is_no_image_cannot_be_read() {
        assert!(open_bytes(b"\x89PNG\r\n\x1a\n not really a png".to_vec()).is_err());
        let mut cut = page(PngFormat::Rgb, (64, 64), color);
        cut.truncate(cut.len() / 2);
        assert!(open_bytes(cut).and_then(|image| Ok(image.load()?)).is_err());
    }
}
