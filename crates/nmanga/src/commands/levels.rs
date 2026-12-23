//! `autolevel2` and `lookup peaks`, from `cli/autolevel.py`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::export::write_bytes;
use nmanga_image::codec;
use nmanga_image::levels::{self, BookPolicy, Levels, PagePeaks, PeakOptions};
use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};

use super::convert::{copy, plan, same_folder, warn_existing};
use super::{Failure, folders, images_in, plural, warn_failed};
use crate::options::{FolderArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg, one_of};
use crate::{UsageError, console, jobs};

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
    folder: FolderArg,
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
    /// The same as `--no-book-peak-fallback`
    #[arg(long, hide = true)]
    legacy: bool,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct Peaks {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    peaks: PeakArgs,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

fn percentage(text: &str) -> Result<f64, &'static str> {
    text.parse()
        .ok()
        .filter(|percentage| (0.0..=100.0).contains(percentage))
        .ok_or("not a number from 0 to 100")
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
        if self.legacy {
            console::deprecated("--legacy", "`-nbp`");
        }
        let (output, recursive) = (&self.output.output, self.recursive.recursive);
        let mut result = Ok(());
        for folder in folders(&self.folder.path, recursive, Some(output))? {
            let output = match folder.file_name().filter(|_| recursive) {
                Some(name) => output.join(name),
                None => output.clone(),
            };
            ensure!(
                !same_folder(&folder, &output),
                UsageError("the output folder is the folder the images are in".into())
            );
            if recursive {
                console::info(&format!("Processing {}", console::file_name(&folder)));
            }
            // The other folders are still done.
            result = self.level(&folder, &output).and(result);
        }
        result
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
        let options = self.peaks.options();
        let measured = jobs::run("Analyzing", &planned, self.threads.threads, |(from, _)| {
            levels::measure(&codec::open(from)?, &options)
        });
        let mut failed: Vec<Failure> = Vec::new();
        let (mut pages, mut peaks) = (Vec::new(), Vec::new());
        for ((from, to), result) in planned.iter().zip(measured) {
            match result {
                Ok(found) => {
                    pages.push((from, to));
                    peaks.push(found);
                }
                Err(error) => failed.push((from, error.to_string())),
            }
        }

        fs::create_dir_all(output)
            .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
        let mut work: Vec<_> = pages.into_iter().zip(self.resolve(&peaks)).collect();
        // An image is copied under its own name, so that one counts as well.
        let existing: Vec<PathBuf> = work
            .extract_if(.., |((from, to), _)| {
                to.exists() || output.join(from.file_name().unwrap_or_default()).exists()
            })
            .map(|((_, to), _)| to.clone())
            .collect();
        warn_existing(&existing, "");

        let results = jobs::run(
            "Leveling",
            &work,
            self.threads.threads,
            |((from, to), levels)| self.write(from, to, *levels),
        );
        let (mut leveled, mut others) = (0, 0);
        for (((from, _), levels), result) in work.iter().zip(results) {
            match result {
                Ok(()) if levels.is_some() => leveled += 1,
                Ok(()) => others += 1,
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
        warn_failed("level", &failed);
        ensure!(
            failed.is_empty(),
            "could not level {} of {}",
            failed.len(),
            plural(planned.len(), "image")
        );
        Ok(())
    }

    /// The levels of every page, or `None` for one that stays as it is.
    fn resolve(&self, pages: &[PagePeaks]) -> Vec<Option<Levels>> {
        let offset = self.peaks.peak_offset;
        if self.no_book_peak_fallback || self.legacy {
            return pages
                .iter()
                .map(|page| Levels::new(page.peaks, offset))
                .collect();
        }
        let policy = BookPolicy {
            offset,
            tolerance: self.book_peak_tolerance,
        };
        let (shared, levels) = levels::by_book(pages, policy);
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

    fn write(&self, from: &Path, to: &Path, levels: Option<Levels>) -> color_eyre::Result<()> {
        if levels.is_none() && !self.force_gray {
            let to = to.with_file_name(from.file_name().unwrap_or_default());
            return copy(from, &to).wrap_err_with(|| format!("cannot copy to {}", to.display()));
        }
        let mut image = codec::open(from)?;
        if levels.is_none() || !self.keep_colorspace {
            image = codec::to_gray(&image)?;
        }
        if let Some(levels) = levels {
            image = levels::apply(&image, levels)?;
        }
        let data = match self.format {
            Format::Png => codec::encode_png(&image)?,
            Format::Jpg => codec::encode_jpeg(&image, 98, false)?,
        };
        write_bytes(to, &data).wrap_err_with(|| format!("cannot write {}", to.display()))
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
        let images = images_in(folder)?;
        if images.is_empty() {
            return Ok(());
        }
        let options = self.peaks.options();
        let results = jobs::run("Analyzing", &images, self.threads.threads, |image| {
            let opened = codec::open(image)?;
            let peaks = levels::measure(&opened, &options)?.peaks;
            Ok::<_, codec::ImageError>(Page {
                image: image.clone(),
                black: levels::black_point(peaks, self.peaks.peak_offset),
                white: peaks.white,
                gamma: levels::gamma(peaks),
                force_gray: !codec::is_stored_gray(&opened) || opened.has_alpha(),
            })
        });
        let mut pages = Vec::new();
        let mut failed: Vec<Failure> = Vec::new();
        for (image, result) in images.iter().zip(results) {
            match result {
                Ok(page) => pages.push(page),
                Err(error) => failed.push((image, error.to_string())),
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
        warn_failed("read", &failed);
        ensure!(
            failed.is_empty(),
            "could not read {} of {}",
            failed.len(),
            plural(images.len(), "image")
        );
        Ok(())
    }
}
