//! Open images, and encode them as PNG, JPEG or JPEG XL, from `encoder.py`.

use std::io::Cursor;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::Arc;

use gambaran::convert::{Space, Target};
use gambaran::core::decoder::Source;
use gambaran::core::error::ImgSeqError;
use gambaran::core::pixel::SampleType;
use gambaran::core::raster::{Picture, Raster};
use gambaran::edit::{self, ChannelSelector};
use gambaran::{Format, OpenOptions, Samples};
use lukisan::gambaran::GambaranImage;
use lukisan::jpegli::{JpegOptions, quality_to_distance};
use lukisan::jxl::{JxlOptions, Speed, TranscodeOptions};
use lukisan::png::PngOptions;
use mangacolor::ogsox_v2::is_low_chroma;
use prasasti_gambar::{Edit, EditPlan, Group, TagSelector, Value, WriteOptions, rewrite};

pub use gambaran::Image;

use crate::deblur::to_srgb;
use crate::resize::{ResizeTarget, resize};
use crate::threads;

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
pub fn open_bytes(data: impl Into<Arc<[u8]>>) -> Result<Image, ImageError> {
    open_source(Source::Bytes {
        name: None,
        data: data.into(),
    })
}

fn open_source(source: Source) -> Result<Image, ImageError> {
    let mut options = OpenOptions {
        max_pixels: Some(MAX_PIXELS),
        ..OpenOptions::default()
    };
    if let Some(limit) = threads::limited() {
        options.threads = options.threads.min(limit);
    }
    Ok(gambaran::open(source, options)?)
}

/// Whether the image is stored in gray. One in colour that only shows gray is not.
pub fn is_stored_gray(image: &Image) -> bool {
    image.layout().space == Space::Gray
}

/// The pixels of an image in 8 bits of gray or RGB without alpha, if it is one, and so without a copy.
pub fn plain(image: &Image) -> Result<Option<Arc<Raster>>, ImageError> {
    let layout = image.layout();
    let is_plain = matches!(layout.space, Space::Gray | Space::Rgb)
        && !layout.alpha
        && layout.depth == 8
        && layout.sample == SampleType::Integer;
    if !is_plain || image.cicp()?.is_some() {
        return Ok(None);
    }
    let (_, planes, _) = image.plane_handles()?;
    Ok(match <[_; 1]>::try_from(planes) {
        Ok([plane]) => Some(plane),
        Err(_) => None,
    })
}

/// The pixels of an image as they are, which is only a copy if something else has them too.
pub fn into_pixels(image: Image) -> Result<Vec<u8>, ImageError> {
    let (_, planes, _) = image.plane_handles()?;
    drop(image);
    let planes = planes
        .into_iter()
        .map(|plane| match Arc::try_unwrap(plane) {
            Ok(plane) => plane.data,
            Err(shared) => shared.data.clone(),
        });
    let all = planes.reduce(|mut all, plane| {
        all.extend(plane);
        all
    });
    Ok(all.unwrap_or_default())
}

/// Whether the image shows no colour, by comparing its channels. One that is stored in gray is not
/// decoded for that, so this does not find out if it is broken.
pub fn looks_gray(image: &Image) -> Result<bool, ImageError> {
    if is_stored_gray(image) {
        return Ok(true);
    }
    let image = without_yuv(image)?;
    let layout = image.layout();
    let (_, planes, palette) = image.plane_handles()?;
    let raster = match (layout.space, palette) {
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
    if sample == 1 {
        return Ok(is_low_chroma(&raster.data, channels, 0, 0));
    }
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

/// Convert to 8 bits of RGB, without alpha.
pub fn to_rgb(image: &Image) -> Result<Image, ImageError> {
    eight_bits(image, false)
}

/// The pixels of a page as 8-bit RGB with its width and height, which is what a model takes. Alpha
/// is left out, see [`from_rgb8`].
pub fn rgb8(image: &Image) -> Result<(Vec<u8>, (u32, u32)), ImageError> {
    let managed = match image.layout().space {
        Space::Lab | Space::Xyz => true,
        Space::Cmyk => image.icc_profile().is_some(),
        _ => false,
    };
    let image = if managed {
        eight_bits(&to_srgb(image)?, false)?
    } else {
        eight_bits(image, false)?
    };
    Ok((image.tobytes()?, image.size()))
}

/// How much two images differ.
#[derive(Debug, Clone, Copy)]
pub struct PixelDifference {
    /// The percentage of pixels with a channel that differs.
    pub percent: f64,
    /// The average difference of a channel, from 0 to 255.
    pub mean: f64,
    /// Whether their sizes differ, so that they were made as small as the smaller one.
    pub resized: bool,
}

/// Compare the pixels of two images, as `compare_image_pixels` in the Python version does. Alpha
/// is compared too if one of them has it.
pub fn compare_pixels(old: Vec<u8>, new: Vec<u8>) -> Result<PixelDifference, ImageError> {
    let (old, new) = (open_bytes(old)?, open_bytes(new)?);
    let alpha = old.has_alpha() || new.has_alpha();
    let size = (old.width().min(new.width()), old.height().min(new.height()));
    let resized = old.size() != new.size();
    let pixels = |image: &Image| {
        let target = Target {
            space: Some(Space::Rgb),
            alpha: Some(alpha),
            depth: Some(8),
            sample: Some(SampleType::Integer),
            ..Target::default()
        };
        let image = image.convert(target)?;
        let image = if image.size() == size {
            image
        } else {
            let (width, height) = size;
            resize(&image, ResizeTarget::Exact { width, height }, "lanczos3")?
        };
        Ok::<_, ImageError>(image.tobytes()?)
    };
    let channels = if alpha { 4 } else { 3 };
    let (old, new) = (pixels(&old)?, pixels(&new)?);
    let (mut differing, mut total) = (0u64, 0u64);
    for (a, b) in old.chunks_exact(channels).zip(new.chunks_exact(channels)) {
        let sum: u64 = a
            .iter()
            .zip(b)
            .map(|(&a, &b)| u64::from(a.abs_diff(b)))
            .sum();
        differing += u64::from(sum > 0);
        total += sum;
    }
    let count = (old.len() / channels).max(1) as f64;
    Ok(PixelDifference {
        percent: differing as f64 / count * 100.0,
        mean: total as f64 / (count * channels as f64),
        resized,
    })
}

/// The page that 8-bit RGB `pixels` of `width` by `height` make in place of `source`. A gray page
/// stays gray, alpha comes back at the new size, and a color profile that still fits is kept.
pub fn from_rgb8(
    mut pixels: Vec<u8>,
    (width, height): (u32, u32),
    source: &Image,
) -> Result<Image, ImageError> {
    let palette = source.layout().space == Space::Palette;
    let gray = is_stored_gray(source) || (palette && looks_gray(source)?);
    let threads = source.threads();
    let image = |pixels, channels| {
        let shape = vec![height as usize, width as usize, channels];
        edit::from_samples(Samples::U8(pixels), shape, None, None, None, None, threads)
            .map_err(|error| ImageError::Edit(error.to_string()))
    };
    let mut channels = 3;
    if gray {
        pixels = eight_bits(&image(pixels, channels)?, true)?.tobytes()?;
        channels = 1;
    }
    if source.has_alpha() {
        let alpha = source
            .channel(ChannelSelector::Name("A".into()))
            .map_err(|error| ImageError::Edit(error.to_string()))?;
        let size = ResizeTarget::Exact { width, height };
        let alpha = resize(&eight_bits(&alpha, true)?, size, "bicubic")?.tobytes()?;
        pixels = pixels
            .chunks_exact(channels)
            .zip(alpha)
            .flat_map(|(colors, alpha)| colors.iter().copied().chain([alpha]))
            .collect();
        channels += 1;
    }
    let made = image(pixels, channels)?;
    // A profile for other pixels, such as CMYK ones, is refused.
    if let Ok(Some(profile)) = source.profile()
        && let Ok(with) = made.with_profile(Some(&profile))
    {
        return Ok(with);
    }
    Ok(made)
}

/// Convert to 8 bits of RGB with alpha.
pub fn rgba8(image: &Image) -> Result<Image, ImageError> {
    Ok(image.convert(Target {
        space: Some(Space::Rgb),
        alpha: Some(true),
        depth: Some(8),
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
    encode_png_as(image, &PngOptions::default())
}

/// Like [`encode_png`], packing 8-bit gray images with at most 16 shades into 1/2/4-bit gray or
/// indexed PNG.
pub fn encode_png_packed(image: &Image) -> Result<Vec<u8>, ImageError> {
    encode_png_as(image, &PngOptions::default().with_pack_gray(true))
}

/// [`encode_png`] in a seventh of the time, for a file that is larger and soon deleted again.
pub fn encode_png_fast(image: &Image) -> Result<Vec<u8>, ImageError> {
    encode_png_as(image, &PngOptions::default().with_ultra_fast(true))
}

/// Like [`encode_png_fast`], packing 8-bit gray images with at most 16 shades into 1/2/4-bit gray
/// or indexed PNG.
pub fn encode_png_fast_packed(image: &Image) -> Result<Vec<u8>, ImageError> {
    encode_png_as(
        image,
        &PngOptions::default()
            .with_ultra_fast(true)
            .with_pack_gray(true),
    )
}

fn encode_png_as(image: &Image, options: &PngOptions) -> Result<Vec<u8>, ImageError> {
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
        return Ok(lukisan::gambaran::encode_png(image, options)?);
    }
    let image = common_samples(&without_yuv(image)?, Some(8))?;
    if !matches!(image.layout().space, Space::Gray | Space::Rgb) {
        return Err(ImageError::Unsupported {
            format: "PNG",
            mode: image.mode(),
        });
    }
    encode(&image, |image| {
        lukisan::gambaran::encode_png(image, options)
    })
}

/// A white page in gray, as a PNG.
pub fn white_png((width, height): (u32, u32)) -> Result<Vec<u8>, ImageError> {
    let pixels = vec![u8::MAX; width as usize * height as usize];
    encode_png(&from_pixels(pixels, (width, height))?)
}

/// An image of 8-bit gray, RGB or RGBA `pixels`, whichever their number fits.
pub fn from_pixels(pixels: Vec<u8>, (width, height): (u32, u32)) -> Result<Image, ImageError> {
    let mut shape = vec![height as usize, width as usize];
    let area = shape[0] * shape[1];
    if pixels.len() != area {
        // Of a wrong length, `from_samples` says so.
        shape.push(if pixels.len() == area * 4 { 4 } else { 3 });
    }
    let threads = NonZeroUsize::MIN;
    edit::from_samples(Samples::U8(pixels), shape, None, None, None, None, threads)
        .map_err(|error| ImageError::Edit(error.to_string()))
}

/// Whether [`encode_png`] keeps the pixels as they are.
pub fn fits_png(image: &Image) -> bool {
    let layout = image.layout();
    layout.space != Space::Cmyk && layout.sample != SampleType::Float
}

/// Whether an image that was a PNG in between gives the same in every way.
pub fn is_same_as_png(image: &Image) -> bool {
    let layout = image.layout();
    matches!(layout.space, Space::Gray | Space::Rgb)
        && matches!(layout.depth, 8 | 16)
        && layout.sample == SampleType::Integer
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

/// Encode as JPEG XL, with an effort from 1 to 10 as in `cjxl`. For an unmodified JPEG at a
/// lossless distance (0), it transcodes the JPEG stream directly with reconstruction data instead
/// of re-encoding pixels, and only stamps `JXLEffort` in Exif. Otherwise it stamps both
/// `JXLDistance` and `JXLEffort`.
pub fn encode_jxl(
    image: &Image,
    target: JxlTarget,
    effort: u8,
    threads: usize,
) -> Result<Vec<u8>, ImageError> {
    let lossless = matches!(target, JxlTarget::Distance(distance) if distance <= 0.0);
    if lossless && let Some(data) = transcode_jpeg_jxl(image, effort, threads) {
        return stamp_jxl(data, None, effort);
    }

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
    stamp_jxl(data, Some(distance), effort)
}

fn transcode_jpeg_jxl(image: &Image, effort: u8, threads: usize) -> Option<Vec<u8>> {
    if image.format() != Some(Format::Jpeg) || !image.is_original() {
        return None;
    }
    let options = TranscodeOptions {
        jpeg_reconstruction: Some(true),
        num_threads: Some(threads.max(1)),
        speed: Some(speed(effort)),
        ..TranscodeOptions::default()
    };
    let result = match image.source()? {
        Source::Bytes { data, .. } => lukisan::jxl::transcode_jpeg_lossless(data, &options),
        Source::Path(path) => {
            let data = std::fs::read(path).ok()?;
            lukisan::jxl::transcode_jpeg_lossless(&data, &options)
        }
    };
    result.ok()
}

fn stamp_jxl(data: Vec<u8>, distance: Option<f32>, effort: u8) -> Result<Vec<u8>, ImageError> {
    let tag = |name| TagSelector::qualified(Group::Ifd0, name);
    let mut plan = EditPlan::default();
    if let Some(distance) = distance {
        let rounded = (f64::from(distance) * 1e4).round() / 1e4;
        plan.push(Edit::set(tag("JXLDistance"), Value::Float(rounded)));
    }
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

    use gambaran::Profile;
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
    fn packed_png_reduces_few_gray_shades_losslessly() {
        let uniform = open_bytes(page(PngFormat::Gray, (13, 5), |x, y, _| {
            [0, 85, 170, 255][(x + y) % 4]
        }))
        .unwrap();
        let data = encode_png_packed(&uniform).unwrap();
        assert_eq!(&data[24..26], &[2, 0]);
        let again = open_bytes(data).unwrap();
        assert_eq!(again.mode(), "L");
        assert_eq!(pixels(&eight_bits(&again, true).unwrap()), pixels(&uniform));

        let custom = open_bytes(page(PngFormat::Gray, (13, 5), |x, y, _| {
            [0, 23, 140, 255][(x + y) % 4]
        }))
        .unwrap();
        let data = encode_png_packed(&custom).unwrap();
        assert_eq!(&data[24..26], &[2, 3]);
        let again = open_bytes(data).unwrap();
        assert_eq!(again.mode(), "P");
        assert_eq!(pixels(&eight_bits(&again, true).unwrap()), pixels(&custom));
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
    fn lossless_jxl_transcodes_unmodified_jpeg() {
        let rgb = open_bytes(page(PngFormat::Rgb, (16, 16), color)).unwrap();
        let jpeg = encode_jpeg(&rgb, 90, false).unwrap();

        let from_bytes = open_bytes(jpeg.clone()).unwrap();
        let transcoded = encode_jxl(&from_bytes, JxlTarget::Distance(0.0), 4, 1).unwrap();
        assert!(transcoded.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n"));
        assert!(transcoded.windows(4).any(|box_type| box_type == b"jbrd"));
        let tags = read(&mut Bytes::new(&transcoded), &ReadOptions::default()).unwrap();
        assert!(
            tags.get(&TagSelector::qualified(Group::Ifd0, "JXLDistance"))
                .is_none()
        );
        let effort = tags
            .get(&TagSelector::qualified(Group::Ifd0, "JXLEffort"))
            .unwrap()
            .display_value();
        assert_eq!(effort, "4");
        // Transcoded JXL preserves the JPEG bitstream in `jbrd`, though decoding
        // through jxl-rs uses a different IDCT/upsampler than zune-jpeg.
        let decoded = open_bytes(transcoded).unwrap();
        assert_eq!(
            (decoded.mode(), decoded.size()),
            (from_bytes.mode(), from_bytes.size())
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("page.jpg");
        std::fs::write(&path, &jpeg).unwrap();
        let from_path = open(&path).unwrap();
        let transcoded = encode_jxl(&from_path, JxlTarget::Distance(0.0), 3, 1).unwrap();
        assert!(transcoded.windows(4).any(|box_type| box_type == b"jbrd"));

        // Lossy targets and edited images re-encode instead of transcoding.
        let lossy = encode_jxl(&from_bytes, JxlTarget::Distance(1.0), 4, 1).unwrap();
        assert!(!lossy.windows(4).any(|box_type| box_type == b"jbrd"));
        let lossy_tags = read(&mut Bytes::new(&lossy), &ReadOptions::default()).unwrap();
        assert!(
            lossy_tags
                .get(&TagSelector::qualified(Group::Ifd0, "JXLDistance"))
                .is_some()
        );

        let profile = gambaran::Profile::builtin("srgb").unwrap();
        let retagged = from_bytes.with_profile(Some(&profile)).unwrap();
        let reencoded = encode_jxl(&retagged, JxlTarget::Distance(0.0), 4, 1).unwrap();
        assert!(!reencoded.windows(4).any(|box_type| box_type == b"jbrd"));
        let reencoded_tags = read(&mut Bytes::new(&reencoded), &ReadOptions::default()).unwrap();
        assert!(
            reencoded_tags
                .get(&TagSelector::qualified(Group::Ifd0, "JXLDistance"))
                .is_some()
        );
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

    /// What a model that repeats each pixel twice makes of a page.
    fn doubled(source: &Image) -> Image {
        let (rgb, (width, height)) = rgb8(source).unwrap();
        let mut output = Vec::new();
        for row in rgb.chunks_exact(width as usize * 3) {
            let wide: Vec<u8> = row
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [*p; 2])
                .flatten()
                .collect();
            output.extend(wide.repeat(2));
        }
        from_rgb8(output, (width * 2, height * 2), source).unwrap()
    }

    #[test]
    fn a_model_page_keeps_its_mode() {
        let flat = |_, _, channel| [40, 90, 200, 77][channel];
        for (format, mode) in [
            (PngFormat::Gray, "L"),
            (PngFormat::GrayAlpha, "LA"),
            (PngFormat::Rgb, "RGB"),
            (PngFormat::Rgba, "RGBA"),
        ] {
            let image = open_bytes(page(format, (4, 3), flat)).unwrap();
            let made = doubled(&image);
            assert_eq!((made.mode(), made.size()), (mode, (8, 6)));
            assert_eq!(
                pixels(&made),
                pixels(&image)[..format.channels()].repeat(48)
            );
        }
    }

    #[test]
    fn a_model_page_has_eight_bits_and_no_palette() {
        let options = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
        // Only the high bytes say how bright these are.
        let data = lukisan::encode_png([0x1200u16, 0xfe00].as_slice(), 2, 1, &options).unwrap();
        let made = doubled(&open_bytes(data).unwrap());
        assert_eq!((made.mode(), made.bit_depth()), ("L", 8));
        assert_eq!(pixels(&made)[..4], [0x12, 0x12, 0xfd, 0xfd]);

        for (colors, transparency, mode) in [
            ([10, 10, 10, 200, 200, 200], None, "L"),
            ([10, 10, 10, 200, 200, 200], Some(vec![0, 255]), "LA"),
            ([255, 0, 0, 0, 255, 0], None, "RGB"),
            ([255, 0, 0, 0, 255, 0], Some(vec![0, 255]), "RGBA"),
        ] {
            let options = PngOptions {
                format: PngFormat::Indexed,
                bit_depth: 1,
                palette: Some(colors.to_vec()),
                transparency,
                ..PngOptions::default()
            };
            let data = lukisan::encode_png([0u8, 1].as_slice(), 2, 1, &options).unwrap();
            assert_eq!(doubled(&open_bytes(data).unwrap()).mode(), mode);
        }
    }

    #[test]
    fn a_model_page_keeps_a_profile_that_still_fits() {
        let image = open_bytes(page(PngFormat::Rgb, (4, 3), color)).unwrap();
        let srgb = Profile::builtin("srgb").unwrap();
        let tagged = image.with_profile(Some(&srgb)).unwrap();
        let made = doubled(&tagged);
        assert_eq!(made.icc_profile(), tagged.icc_profile());
        let written = open_bytes(encode_png(&made).unwrap()).unwrap();
        assert_eq!(written.icc_profile(), tagged.icc_profile());

        // Lab and CMYK are not what PNG holds, so their pages and profiles are gone.
        let lab = Profile::builtin("lab").unwrap();
        let lab = image.icc_transform(&lab, None, Default::default()).unwrap();
        let cmyk = image
            .convert(Target {
                space: Some(Space::Cmyk),
                ..Target::default()
            })
            .unwrap();
        for image in [lab, cmyk] {
            let made = doubled(&image);
            assert_eq!(made.mode(), "RGB");
            assert!(made.icc_profile().is_none());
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
