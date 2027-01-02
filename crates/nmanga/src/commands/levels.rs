//! `autolevel2` and `lookup peaks`, from `cli/autolevel.py`.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use clap::Args;
use color_eyre::eyre::WrapErr;
use nmanga_core::export::write_bytes;
use nmanga_image::codec::{self, ImageError};
use nmanga_image::levels::{self, Levels, PagePeaks, PeakOptions};
use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};

use super::convert::{change_or_copy, each_folder, plan};
use super::{check_failed, images_in, open_from_source, open_source, plural};
use crate::options::{
    PathOrArchiveArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg, one_of, percentage,
};
use crate::{console, jobs};

const PEAKS: &str = "Peak Options";

#[derive(Debug, Args)]
struct PeakArgs {
    /// How far from pure black and white to look for the peaks of the histogram
    #[arg(
        long,
        alias = "ul",
        value_name = "INTEGER RANGE 1<=x<=255",
        value_parser = clap::value_parser!(u8).range(1..),
        allow_negative_numbers = true,
        default_value_t = 64,
        help_heading = PEAKS
    )]
    upper_limit: u8,
    /// The percentage of the pixels that a peak needs to be preferred over the others
    #[arg(
        long,
        alias = "pmp",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        default_value_t = 0.25,
        help_heading = PEAKS
    )]
    peak_min_pct: f64,
    /// The percentage of the pixels by which such a peak has to stand out from nearby shades
    #[arg(
        long,
        alias = "ppm",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        help_heading = PEAKS
    )]
    peak_prominence_pct: Option<f64>,
    /// Added to the black that was found, which is a shade from 0 to 255
    #[arg(
        long,
        alias = "po",
        value_name = "INTEGER RANGE -100<=x<=100",
        value_parser = clap::value_parser!(i64).range(-100..=100),
        allow_negative_numbers = true,
        default_value_t = 0,
        help_heading = PEAKS
    )]
    peak_offset: i64,
    /// Leave white as it is and only look for black
    #[arg(long, help_heading = PEAKS)]
    no_white: bool,
}

#[derive(Debug, Clone, Copy)]
enum Format {
    Png,
    Jpg,
}

#[derive(Debug, Args)]
pub struct Autolevel2 {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    peaks: PeakArgs,
    /// Level each page only by its own black, not by the one most pages share
    #[arg(long, alias = "nbp", help_heading = PEAKS)]
    no_book_peak_fallback: bool,
    /// How far the black of a page may be above that of the book before it counts as a dark tone,
    /// and the page is leveled by the book
    #[arg(
        long,
        alias = "bpt",
        value_name = "INTEGER RANGE 0<=x<=127",
        value_parser = clap::value_parser!(u8).range(..=127),
        allow_negative_numbers = true,
        default_value_t = 6,
        help_heading = PEAKS
    )]
    book_peak_tolerance: u8,
    /// Also convert the images that are not leveled to gray
    #[arg(long, alias = "gr")]
    force_gray: bool,
    /// Keep the colors of the images that are leveled
    #[arg(long, alias = "kc")]
    keep_colorspace: bool,
    /// The format of the images that are changed
    #[arg(
        short,
        long,
        default_value = "png",
        value_parser = one_of([("png", Format::Png), ("jpg", Format::Jpg)])
    )]
    format: Format,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct Peaks {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    peaks: PeakArgs,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

impl PeakArgs {
    fn options(&self) -> PeakOptions {
        PeakOptions {
            upper_limit: self.upper_limit,
            peak_percentage: Some(self.peak_min_pct),
            peak_prominence: self.peak_prominence_pct,
            skip_white: self.no_white,
        }
    }
}

impl Autolevel2 {
    pub fn run(self) -> color_eyre::Result<()> {
        each_folder(
            &self.folder.path,
            &self.output.output,
            self.recursive.recursive,
            |folder, output| self.level(folder, output),
        )
    }

    fn level(&self, folder: &Path, output: &Path) -> color_eyre::Result<()> {
        let images = images_in(folder)?;
        if images.is_empty() {
            return Ok(());
        }
        let extension = match self.format {
            Format::Png => "png",
            Format::Jpg => "jpg",
        };
        let planned = plan(&images, output, extension)?;
        let (options, threads) = (self.peaks.options(), self.threads.threads);
        let measured = jobs::run("Analyzing", &images, threads, |image| {
            levels::measure(&jobs::open(image)?, &options)
        })?;
        let mut failed = Vec::new();
        let (mut pages, mut peaks) = (Vec::new(), Vec::new());
        for ((from, to), result) in planned.into_iter().zip(measured) {
            match result {
                Ok(found) => {
                    pages.push((from, to));
                    peaks.push(found);
                }
                Err(error) => failed.push((from, error.to_string())),
            }
        }
        let work = pages
            .into_iter()
            .zip(self.resolve(&peaks))
            .map(|((from, to), levels)| (from, to, levels))
            .collect();

        let (mut leveled, mut others) = (0, 0);
        for (from, levels, result) in change_or_copy("Leveling", work, threads, |page, levels| {
            self.change(page, *levels)
        })? {
            match result {
                Ok(_) if levels.is_some() => leveled += 1,
                Ok(_) => others += 1,
                Err(error) => failed.push((from, format!("{error:#}"))),
            }
        }
        if leveled > 0 {
            console::done(&format!("Leveled {}", plural(leveled, "image")));
        }
        if others > 0 {
            let others = plural(others, "image");
            console::done(&if self.force_gray {
                format!("Converted {others} to gray without leveling")
            } else {
                format!("Copied {others} without leveling")
            });
        }
        check_failed("level", &failed, images.len())
    }

    /// The levels of every page, or `None` for one that stays as it is.
    fn resolve(&self, pages: &[PagePeaks]) -> Vec<Option<Levels>> {
        let tolerance = (!self.no_book_peak_fallback).then_some(self.book_peak_tolerance);
        let (shared, levels) = levels::of_pages(pages, self.peaks.peak_offset, tolerance);
        if tolerance.is_none() {
            return levels;
        }
        console::info(&match shared {
            Some(black) => format!(
                "Most pages have a black of {black}, which is used for those without a usable one"
            ),
            None => {
                "The pages share no black, so those without a usable one are not leveled".into()
            }
        });
        levels
    }

    fn change(&self, page: &Path, levels: Option<Levels>) -> Result<Option<Vec<u8>>, ImageError> {
        if levels.is_none() && !self.force_gray {
            return Ok(None);
        }
        let image = levels::level(&jobs::open(page)?, levels, self.keep_colorspace)?;
        match self.format {
            Format::Png => codec::encode_png(&image),
            Format::Jpg => codec::encode_jpeg(&image, 98, false),
        }
        .map(Some)
    }
}

/// An image in the file that `lookup peaks` writes.
#[derive(Serialize)]
struct Page {
    image: PathBuf,
    black: u8,
    white: u16,
    /// None if the black is too light for one.
    gamma: Option<f64>,
    /// Whether leveling would convert it to gray first.
    force_gray: bool,
}

impl Peaks {
    pub fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        let source = open_source(folder)?;
        let images = source.images();
        if images.is_empty() {
            console::warn(&format!("there are no images in {}", folder.display()));
            return Ok(());
        }
        let source = Mutex::new(source);
        let options = self.peaks.options();
        let results = jobs::run("Analyzing", &images, self.threads.threads, |image| {
            let opened = open_from_source(&source, image)?;
            let peaks = levels::measure(&opened, &options)?.peaks;
            let path = image
                .path
                .clone()
                .unwrap_or_else(|| folder.join(&image.file_name));
            Ok::<_, color_eyre::Report>(Page {
                image: path,
                black: levels::black_point(peaks, self.peaks.peak_offset),
                white: peaks.white,
                gamma: levels::gamma(peaks),
                force_gray: !codec::is_stored_gray(&opened) || opened.has_alpha(),
            })
        })?;
        let mut pages = Vec::new();
        let mut failed = Vec::new();
        for (image, result) in images.iter().zip(results) {
            match result {
                Ok(page) => pages.push(page),
                Err(error) => {
                    let path = image
                        .path
                        .clone()
                        .unwrap_or_else(|| folder.join(&image.file_name));
                    failed.push((path, error.to_string()));
                }
            }
        }

        let mut data = Vec::new();
        // The indent of the Python version.
        let format = PrettyFormatter::with_indent(b"    ");
        pages.serialize(&mut Serializer::with_formatter(&mut data, format))?;
        let name = format!("{}_autolevel.json", console::file_name(folder));
        let path = env::current_dir()?.join(name);
        write_bytes(&path, &data).wrap_err_with(|| format!("cannot write {}", path.display()))?;
        console::done(&format!(
            "Wrote the peaks of {} to {}",
            plural(pages.len(), "image"),
            path.display()
        ));
        check_failed("read", &failed, images.len())
    }
}
