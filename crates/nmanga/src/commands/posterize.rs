//! `posterize`, `autoposterize` and `lookup shades`, from `cli/posterize.py`.

use std::path::Path;

use clap::Args;
use nmanga_image::codec::{self, ImageError};
use nmanga_image::posterize::{self, Method};

use super::convert::{change_or_copy, each_folder, plan};
use super::lookup::Images;
use super::{check_failed, images_in, plural};
use crate::console;
use crate::options::{
    FolderArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg, one_of, percentage,
};

#[derive(Debug, Args)]
pub struct Posterize {
    #[command(flatten)]
    folder: FolderArg,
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
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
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
    folder: FolderArg,
    #[command(flatten)]
    threshold: ThresholdArg,
    /// Use evenly spaced shades without dithering, instead of the shades of the page
    #[arg(long, alias = "pm")]
    palette_mode: bool,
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
        let image = codec::open(path)?;
        let posterized = posterize::by_bits(&image, self.bits, self.method)?;
        if self.use_ssimulacra2 {
            let score = posterize::similarity(&image, &posterized)?;
            console::debug(&format!("{}: {score:.2}", console::file_name(path)));
            if score < self.ssim_min {
                return Ok(None);
            }
        }
        codec::encode_png(&posterized).map(Some)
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
        let image = codec::open(path)?;
        // The shades say nothing about the colors.
        if !codec::looks_gray(&image)? {
            return Ok(None);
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
        codec::encode_png(&posterized).map(Some)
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
    for (from, (), result) in change_or_copy("Posterizing", work, threads, |page, ()| change(page))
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
        self.images.list(None, "read", |page| {
            let shades = posterize::shades(&codec::open(page)?, threshold)?;
            Ok(if shades.is_empty() {
                "no shade is common enough".into()
            } else {
                let bits = posterize::bits_for(shades.len());
                format!(
                    "{} in {}",
                    plural(shades.len(), "shade"),
                    plural(bits.into(), "bit")
                )
            })
        })
    }
}
