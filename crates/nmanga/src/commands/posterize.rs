//! `posterize`, `autoposterize` and `lookup shades`, from `cli/posterize.py`.

use std::path::Path;

use clap::Args;
use nmanga_image::codec::{self, ImageError};
use nmanga_image::posterize::{
    self, AUTO_MAX_BLOCK_FC_PCT, AUTO_MAX_BLOCK_SMOOTH_MAE, AutoPosterize, BandingLimits, Method,
};

use super::convert::{change_or_copy, each_folder, plan};
use super::lookup::Images;
use super::{check_failed, images_in, plural};
use crate::options::{
    PathOrArchiveArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg, one_of, percentage,
};
use crate::{console, jobs};

#[derive(Debug, Args)]
pub struct Posterize {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    /// How many bits the shades of the result have to fit in, such as 4 for 16 shades
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=8",
        value_parser = clap::value_parser!(u8).range(1..=8),
        allow_negative_numbers = true,
        default_value_t = 4
    )]
    bits: u8,
    /// Use evenly spaced shades, or with `lloyd` the ones closest to those of the page
    #[arg(
        short,
        long,
        default_value = "lloyd",
        value_parser = one_of([("even", Method::Even), ("lloyd", Method::Lloyd)])
    )]
    method: Method,
    /// Compare each result with its page, and copy the page if they are too different
    #[arg(long, alias = "ssim")]
    use_ssimulacra2: bool,
    /// The lowest SSIMULACRA2 score that is good enough, where 100 is no difference
    #[arg(
        long,
        alias = "smin",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        default_value_t = 80.0
    )]
    ssim_min: f64,
    #[command(flatten)]
    banding: BandingArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
struct BandingArg {
    /// Check each page for local banding and tone shift, and copy it if it would band
    #[arg(long, alias = "banding")]
    check_banding: bool,
    /// The highest false-contour percentage allowed in any block when checking for banding
    #[arg(
        long,
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        default_value_t = AUTO_MAX_BLOCK_FC_PCT
    )]
    max_fc: f64,
    /// The highest smooth-area mean absolute error (0..=255) allowed in any block
    #[arg(
        long,
        value_name = "FLOAT RANGE 0<=x<=255",
        value_parser = shade_error,
        allow_negative_numbers = true,
        default_value_t = AUTO_MAX_BLOCK_SMOOTH_MAE
    )]
    max_smooth_mae: f64,
}

impl BandingArg {
    fn limits(&self) -> Option<BandingLimits> {
        self.check_banding.then_some(BandingLimits {
            max_fc_pct: self.max_fc,
            max_smooth_mae: self.max_smooth_mae,
        })
    }
}

#[derive(Debug, Args)]
struct ThresholdArg {
    /// The percentage of the pixels that need to have a shade for it to count
    #[arg(
        long,
        alias = "th",
        value_name = "FLOAT RANGE 0<x<=100",
        value_parser = share,
        allow_negative_numbers = true,
        default_value_t = 0.01
    )]
    threshold: f64,
}

#[derive(Debug, Args)]
pub struct Autoposterize {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    threshold: ThresholdArg,
    /// Use evenly spaced shades without dithering, instead of the shades of the page
    #[arg(long, alias = "pm")]
    palette_mode: bool,
    #[command(flatten)]
    banding: BandingArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct Shades {
    #[command(flatten)]
    images: Images,
    #[command(flatten)]
    threshold: ThresholdArg,
}

/// A percentage above 0, as every shade would count with 0.
fn share(text: &str) -> Result<f64, &'static str> {
    percentage(text)
        .ok()
        .filter(|share| *share > 0.0)
        .ok_or("not a number above 0 and up to 100")
}

/// A mean shade error from 0 to 255.
fn shade_error(text: &str) -> Result<f64, &'static str> {
    text.parse()
        .ok()
        .filter(|value| (0.0..=255.0).contains(value))
        .ok_or("not a number from 0 to 255")
}

impl Posterize {
    pub fn run(self) -> color_eyre::Result<()> {
        let threads = self.threads.threads;
        each_folder(
            &self.folder.path,
            &self.output.output,
            self.recursive.recursive,
            |folder, output| posterize(folder, output, threads, |page| self.change(page)),
        )
    }

    fn change(&self, path: &Path) -> Result<Option<Vec<u8>>, ImageError> {
        let image = jobs::open(path)?;
        let posterized = if let Some(limits) = self.banding.limits() {
            let (made, report) =
                posterize::by_bits_checked(&image, self.bits, self.method, limits)?;
            console::debug(&format!(
                "{}: FC {:.2}%, smooth MAE {:.2}",
                console::file_name(path),
                report.max_block_fc_pct,
                report.max_block_smooth_mae,
            ));
            let Some(made) = made else {
                return Ok(None);
            };
            made
        } else {
            posterize::by_bits(&image, self.bits, self.method)?
        };
        if self.use_ssimulacra2 {
            let score = posterize::similarity(&image, &posterized)?;
            console::debug(&format!("{}: {score:.2}", console::file_name(path)));
            if score < self.ssim_min {
                return Ok(None);
            }
        }
        codec::encode_png_packed(&posterized).map(Some)
    }
}

impl Autoposterize {
    pub fn run(self) -> color_eyre::Result<()> {
        let threads = self.threads.threads;
        each_folder(
            &self.folder.path,
            &self.output.output,
            self.recursive.recursive,
            |folder, output| posterize(folder, output, threads, |page| self.change(page)),
        )
    }

    fn change(&self, path: &Path) -> Result<Option<Vec<u8>>, ImageError> {
        let image = jobs::open(path)?;
        // The shades say nothing about the colors.
        if !codec::looks_gray(&image)? {
            return Ok(None);
        }
        if let Some(limits) = self.banding.limits() {
            let method = if self.palette_mode {
                Method::Even
            } else {
                Method::Lloyd
            };
            return match posterize::auto_bits(&image, 4..=4, method, limits)? {
                AutoPosterize::Lossless { image, bits } => {
                    console::debug(&format!(
                        "{}: {bits}-bit lossless",
                        console::file_name(path)
                    ));
                    codec::encode_png_packed(&image).map(Some)
                }
                AutoPosterize::Posterized {
                    image,
                    report,
                    bits,
                } => {
                    console::debug(&format!(
                        "{}: {bits}-bit (FC {:.2}%, smooth MAE {:.2})",
                        console::file_name(path),
                        report.max_block_fc_pct,
                        report.max_block_smooth_mae,
                    ));
                    codec::encode_png_packed(&image).map(Some)
                }
                AutoPosterize::Skipped(report) => {
                    console::debug(&format!(
                        "{}: skipped banding (FC {:.2}%, smooth MAE {:.2})",
                        console::file_name(path),
                        report.max_block_fc_pct,
                        report.max_block_smooth_mae,
                    ));
                    Ok(None)
                }
            };
        }
        let shades = posterize::shades(&image, self.threshold.threshold)?;
        let bits = posterize::bits_for(shades.len());
        if shades.is_empty() || bits == 8 {
            return Ok(None);
        }
        let posterized = if self.palette_mode {
            posterize::by_bits(&image, bits, Method::Even)?
        } else {
            posterize::by_shades(&image, &shades)?
        };
        codec::encode_png_packed(&posterized).map(Some)
    }
}

fn posterize(
    folder: &Path,
    output: &Path,
    threads: u32,
    change: impl Fn(&Path) -> Result<Option<Vec<u8>>, ImageError> + Sync,
) -> color_eyre::Result<()> {
    let images = images_in(folder)?;
    let work = plan(&images, output, "png")?
        .into_iter()
        .map(|(from, to)| (from, to, ()))
        .collect();
    let (mut posterized, mut copied) = (0, 0);
    let mut failed = Vec::new();
    for (from, (), result) in change_or_copy("Posterizing", work, threads, |page, ()| change(page))?
    {
        match result {
            Ok(true) => posterized += 1,
            Ok(false) => copied += 1,
            Err(error) => failed.push((from, format!("{error:#}"))),
        }
    }
    if posterized > 0 {
        console::done(&format!("Posterized {}", plural(posterized, "image")));
    }
    if copied > 0 {
        let copied = plural(copied, "image");
        console::done(&format!("Copied {copied} without posterizing"));
    }
    check_failed("posterize", &failed, images.len())
}

impl Shades {
    pub fn run(self) -> color_eyre::Result<()> {
        let threshold = self.threshold.threshold;
        self.images
            .list(None, "read", &["shades", "bits"], |source, image| {
                let shades =
                    posterize::shades(&super::open_from_source(source, image)?, threshold)?;
                Ok(if shades.is_empty() {
                    ["none common enough".into(), String::new()]
                } else {
                    let bits = posterize::bits_for(shades.len());
                    [shades.len().to_string(), bits.to_string()]
                })
            })
    }
}
