//! `epub render`, from `cli/epub_stuff.py`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use clap::{Args, ValueEnum};
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::cancel::CancelToken;
use nmanga_core::number::{PageSelection, format_page_numbers};
use nmanga_ebook::epub::render::{Engine, MAX_SIDE, RenderOptions, render, unpack};
use nmanga_image::levels::PeakOptions;
use tempfile::TempDir;

use super::browser::find_or_download;
use super::epub::{check_extension, step};
use super::plural;
use crate::UsageError;
use crate::console::{self, Progress};
use crate::help::DEPRECATED;
use crate::options::{ForceArg, existing_path, output_folder, percentage};

const SIDE: &str = "INTEGER RANGE 1<=x<=16384";
const PAGE: &str = "Page Options";
const COLOR: &str = "Color Options";

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum EngineArg {
    Browser,
    #[default]
    Nmanga,
}

impl From<EngineArg> for Engine {
    fn from(engine: EngineArg) -> Self {
        match engine {
            EngineArg::Browser => Self::Browser,
            EngineArg::Nmanga => Self::Nmanga,
        }
    }
}

/// `1400x2000`, in pixels.
fn size(text: &str) -> Result<(u32, u32), String> {
    let side = |side: &str| {
        side.trim()
            .parse()
            .ok()
            .filter(|side| (1..=MAX_SIDE).contains(side))
    };
    let sides = text.split_once(['x', 'X']);
    let size = sides.and_then(|(width, height)| Some((side(width)?, side(height)?)));
    size.ok_or_else(|| format!("not a width and height up to {MAX_SIDE}, such as 1400x2000"))
}

/// `120%` or `120`, as a part of 1.
fn part(text: &str, least: f64, most: f64) -> Result<f64, String> {
    let number = text.trim().trim_end_matches('%').parse().ok();
    let number = number.filter(|number| (least..=most).contains(number));
    let number: f64 = number.ok_or_else(|| format!("not a percentage from {least} to {most}"))?;
    Ok(number / 100.0)
}

fn scale(text: &str) -> Result<f64, String> {
    part(text, 25.0, 400.0)
}

fn margin(text: &str) -> Result<f64, String> {
    part(text, 0.0, 40.0)
}

#[derive(Debug, Args)]
pub struct Render {
    /// EPUB files, or the folders of unpacked ones
    #[arg(value_name = "EPUB_PATH", value_parser = existing_path(), required = true)]
    books: Vec<PathBuf>,
    /// The folder to save the results. The default is one with the name of the book. If there are more
    /// books, each gets such a folder in this one
    #[arg(
        short,
        long,
        value_name = "DIRECTORY",
        value_parser = output_folder(),
        help_heading = "Output Options"
    )]
    output: Option<PathBuf>,
    /// The pages to draw, e.g. `1`, `1,3`, `2-5`, `odd`, `even`, `odd,10-12` (default: all pages)
    #[arg(
        short,
        long,
        value_name = "1-5,10,odd,even,...",
        help_heading = "Input Options"
    )]
    pages: Option<PageSelection>,
    /// How sharp pages are that are not on an image. Text stays as large on the page. The default is as
    /// many pixels as most pages with only an image have
    #[arg(
        long,
        value_name = "INTEGER RANGE 72<=x<=1200",
        value_parser = clap::value_parser!(u32).range(72..=1200),
        conflicts_with_all = ["size", "default_w"],
        help_heading = PAGE
    )]
    dpi: Option<u32>,
    /// The pixels of such a page, instead of `--dpi`. Pages with only an image keep theirs
    #[arg(
        long,
        value_name = "WIDTHxHEIGHT",
        value_parser = size,
        conflicts_with = "default_w",
        help_heading = PAGE
    )]
    size: Option<(u32, u32)>,
    /// How large the text of a novel is, such as `120%`
    #[arg(long, value_name = "25%-400%", value_parser = scale, help_heading = PAGE)]
    scale: Option<f64>,
    /// How much room is around the text of a novel, as a part of the width of the page (default: 8%)
    #[arg(long, value_name = "0%-40%", value_parser = margin, help_heading = PAGE)]
    margin: Option<f64>,
    /// Leave text at the dark gray that black ink has on paper, such as (35, 31, 32)
    #[arg(long, help_heading = COLOR)]
    no_fix_black: bool,
    /// The darkest black that is made black, of text on top of an image
    #[arg(
        long,
        alias = "ul",
        value_name = "INTEGER RANGE 1<=x<=255",
        value_parser = clap::value_parser!(u8).range(1..),
        allow_negative_numbers = true,
        default_value_t = 60,
        help_heading = COLOR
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
        help_heading = COLOR
    )]
    peak_min_pct: f64,
    /// The percentage of the pixels by which such a peak has to stand out from nearby shades
    #[arg(
        long,
        alias = "ppm",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        help_heading = COLOR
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
        help_heading = COLOR
    )]
    peak_offset: i64,
    /// What draws the pages. `browser` is for what `nmanga` cannot draw yet, but it makes the text of a
    /// novel blank pages
    #[arg(long, value_enum, default_value_t)]
    engine: EngineArg,
    #[command(flatten)]
    force: ForceArg,
    /// The width in `--size`
    #[arg(
        long,
        value_name = SIDE,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SIDE)),
        allow_negative_numbers = true,
        requires = "default_h",
        help_heading = DEPRECATED
    )]
    default_w: Option<u32>,
    /// The height in `--size`
    #[arg(
        long,
        value_name = SIDE,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SIDE)),
        allow_negative_numbers = true,
        requires = "default_w",
        help_heading = DEPRECATED
    )]
    default_h: Option<u32>,
    /// Same as `--no-fix-black`
    #[arg(long, help_heading = DEPRECATED)]
    no_autolevel: bool,
}

impl Render {
    /// Where the pages of each book go.
    fn outputs(&self) -> Result<Vec<PathBuf>, UsageError> {
        if let ([_], Some(output)) = (&*self.books, &self.output) {
            return Ok(vec![output.clone()]);
        }
        let mut seen = HashSet::new();
        let outputs = self.books.iter().map(|book| {
            let name = match book.is_file() {
                true => book.file_stem(),
                // `.` has no name of its own.
                false => book.file_name(),
            };
            let output = self.output.clone().unwrap_or_default();
            let output = output.join(name.unwrap_or_default());
            let is_book = || output.canonicalize().ok() == book.canonicalize().ok();
            if name.is_none() || is_book() {
                return Err(UsageError(format!(
                    "the pages of {} need another folder, give one with `-o`",
                    book.display()
                )));
            }
            if !seen.insert(output.clone()) {
                return Err(UsageError(format!(
                    "two of the books would be saved to {}, so render them one after the other",
                    output.display()
                )));
            }
            Ok(output)
        });
        outputs.collect()
    }

    pub fn run(self) -> color_eyre::Result<()> {
        let is_browser = matches!(self.engine, EngineArg::Browser);
        let unused = [
            (self.dpi.is_some(), "--dpi"),
            (self.scale.is_some(), "--scale"),
            (self.margin.is_some(), "--margin"),
        ];
        if let Some((_, name)) = unused.iter().find(|(given, _)| *given && is_browser) {
            return Err(
                UsageError(format!("`{name}` does nothing with `--engine browser`")).into(),
            );
        }
        let old_size = self.default_w.zip(self.default_h);
        if let Some((width, height)) = old_size {
            console::deprecated("--default-w", &format!("`--size {width}x{height}`"));
        }
        if self.no_autolevel {
            console::deprecated("--no-autolevel", "`--no-fix-black`");
        }
        let peaks = PeakOptions {
            upper_limit: self.upper_limit,
            peak_percentage: Some(self.peak_min_pct),
            peak_prominence: self.peak_prominence_pct,
            skip_white: true,
        };
        let options = RenderOptions {
            engine: self.engine.into(),
            default_size: self.size.or(old_size),
            dpi: self.dpi.map(f64::from),
            scale: self.scale.unwrap_or(1.0),
            margin: self.margin.unwrap_or(RenderOptions::MARGIN),
            pages: self.pages.clone(),
            levels: (!self.no_fix_black && !self.no_autolevel).then_some((peaks, self.peak_offset)),
            force: self.force.force,
        };
        let outputs = self.outputs()?;
        // Without this, Ctrl+C would leave the browser and its profile behind.
        let cancel = console::watch_ctrl_c()?;
        if let ([book], [output]) = (&*self.books, &*outputs) {
            return one(book, output, &options, &cancel);
        }
        let mut failed = Vec::new();
        for (book, output) in self.books.iter().zip(&outputs) {
            if let Err(error) = one(book, output, &options, &cancel) {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                console::error(&format!("{error:#}"));
                failed.push(console::file_name(book));
            }
        }
        ensure!(
            failed.is_empty(),
            "{} of {} could not be rendered: {}",
            failed.len(),
            plural(self.books.len(), "book"),
            failed.join(", ")
        );
        Ok(())
    }
}

/// Renders a book into a folder, and says what came out.
fn one(
    book: &Path,
    output: &Path,
    options: &RenderOptions,
    cancel: &CancelToken,
) -> color_eyre::Result<()> {
    let failed = || format!("cannot render {}", book.display());
    let temp;
    let folder = if book.is_file() {
        check_extension(book)?;
        temp = TempDir::new()?;
        // Messages name the folder, which is the book to whoever reads them.
        let folder = temp.path().join(book.file_name().unwrap_or_default());
        unpack(book, &folder).wrap_err_with(failed)?;
        folder
    } else {
        book.to_owned()
    };

    let mut bar: Option<Progress> = None;
    let mut problem = None;
    let find = || {
        find_or_download(cancel).unwrap_or_else(|error| {
            problem = Some(error);
            None
        })
    };
    let found = render(&folder, output, options, cancel, find, |_, total| {
        step("Rendering", &mut bar, total);
    });
    drop(bar);
    if let Some(problem) = problem {
        return Err(problem);
    }
    let found = found.wrap_err_with(failed)?;
    if let Some(pages) = &options.pages {
        let total = u32::try_from(found.total).unwrap_or(u32::MAX);
        let has = plural(found.total, "page");
        ensure!(
            !pages.within(total).is_empty(),
            "none of the pages are in {}, which has {has}",
            book.display()
        );
        let beyond = format_page_numbers(pages.beyond(total), Some(8));
        if !beyond.is_empty() {
            console::warn(&format!(
                "there are only {has}, so these are left out: {beyond}"
            ));
        }
    }

    let made: Vec<String> = [
        (found.rendered, "rendered"),
        (found.copied, "copied"),
        (found.blank.len(), "blank"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, word)| format!("{count} {word}"))
    .collect();
    let total = found.rendered + found.copied + found.blank.len();
    if total > 0 || found.skipped == 0 {
        let made = match made.is_empty() {
            true => String::new(),
            false => format!(": {}", made.join(", ")),
        };
        console::done(&format!(
            "Saved {} to {}{made}",
            plural(total, "page"),
            output.display()
        ));
    }
    if let Some((width, height)) = found.guessed {
        console::info(&format!(
            "The book does not say how large its pages are, so those with text are {width}x{height}. \
                 `--size` changes that"
        ));
    }
    if !found.fonts.is_empty() {
        let fonts = found
            .fonts
            .iter()
            .map(|(name, font)| format!("{font} for {name}"));
        console::info(&format!(
            "Text without its own font has {}",
            console::few(fonts)
        ));
    }
    if found.skipped > 0 {
        console::skipped(&format!(
            "Skipped {} that exist already, `-f` replaces them",
            plural(found.skipped, "page")
        ));
    }
    if !found.blank.is_empty() {
        console::warn(&format!(
            "made {} with no image blank: {}",
            plural(found.blank.len(), "page"),
            console::few(found.blank.into_iter())
        ));
    }
    if let Some((_, first)) = found.failed.first() {
        let hint = match options.engine {
            Engine::Browser => "",
            Engine::Nmanga => "\n`--engine browser` may be able to",
        };
        console::warn(&format!(
            "could not render {}: {}\nThe first one: {first}{hint}",
            plural(found.failed.len(), "page"),
            console::few(found.failed.iter().map(|(page, _)| page.clone()))
        ));
    }
    ensure!(
        found.failed.is_empty(),
        "could not render every page of {}",
        book.display()
    );
    Ok(())
}
