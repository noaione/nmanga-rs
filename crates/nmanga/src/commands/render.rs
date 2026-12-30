//! `epub render`, from `cli/epub_stuff.py`.

use std::path::PathBuf;

use clap::{Args, ValueEnum};
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_ebook::epub::render::{Engine, MAX_SIDE, RenderOptions, render, unpack};
use nmanga_image::levels::PeakOptions;
use tempfile::TempDir;

use super::browser::find_or_download;
use super::epub::{check_extension, step};
use super::plural;
use crate::console::{self, Progress};
use crate::options::{ForceArg, RequiredOutputFolderArg, existing_path, percentage};

const SIDE: &str = "INTEGER RANGE 1<=x<=16384";

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum EngineArg {
    #[default]
    Browser,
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

#[derive(Debug, Args)]
pub struct Render {
    /// An EPUB file, or the folder of an unpacked one
    #[arg(value_name = "EPUB_PATH", value_parser = existing_path())]
    epub: PathBuf,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    /// The width of a page that does not give one. The default is that of most pages with only an image
    #[arg(
        long,
        value_name = SIDE,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SIDE)),
        allow_negative_numbers = true,
        requires = "default_h"
    )]
    default_w: Option<u32>,
    /// The height of a page that does not give one
    #[arg(
        long,
        value_name = SIDE,
        value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_SIDE)),
        allow_negative_numbers = true,
        requires = "default_w"
    )]
    default_h: Option<u32>,
    /// How many pixels an inch has, which text without its own page needs. It is 12 pt large
    #[arg(
        long,
        value_name = "INTEGER RANGE 72<=x<=1200",
        value_parser = clap::value_parser!(u32).range(72..=1200),
        default_value_t = 300
    )]
    dpi: u32,
    /// The darkest black of the text that is leveled
    #[arg(
        long,
        alias = "ul",
        value_name = "INTEGER RANGE 1<=x<=255",
        value_parser = clap::value_parser!(u8).range(1..),
        allow_negative_numbers = true,
        default_value_t = 60
    )]
    upper_limit: u8,
    /// The percentage of the pixels that a peak needs to be preferred over the others
    #[arg(
        long,
        alias = "pmp",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        default_value_t = 0.25
    )]
    peak_min_pct: f64,
    /// The percentage of the pixels by which such a peak has to stand out from nearby shades
    #[arg(
        long,
        alias = "ppm",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true
    )]
    peak_prominence_pct: Option<f64>,
    /// Added to the black that was found, which is a shade from 0 to 255
    #[arg(
        long,
        alias = "po",
        value_name = "INTEGER RANGE -100<=x<=100",
        value_parser = clap::value_parser!(i64).range(-100..=100),
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    peak_offset: i64,
    /// What draws the pages. `nmanga` needs no browser, but cannot draw every book yet
    #[arg(long, value_enum, default_value_t)]
    engine: EngineArg,
    /// Leave the text as the browser draws it
    #[arg(long)]
    no_autolevel: bool,
    #[command(flatten)]
    force: ForceArg,
}

impl Render {
    pub fn run(self) -> color_eyre::Result<()> {
        let book = &self.epub;
        let output = &self.output.output;
        let peaks = PeakOptions {
            upper_limit: self.upper_limit,
            peak_percentage: Some(self.peak_min_pct),
            peak_prominence: self.peak_prominence_pct,
            skip_white: true,
        };
        let options = RenderOptions {
            engine: self.engine.into(),
            default_size: self.default_w.zip(self.default_h),
            dpi: self.dpi.into(),
            levels: (!self.no_autolevel).then_some((peaks, self.peak_offset)),
            force: self.force.force,
        };
        // Without this, Ctrl+C would leave the browser and its profile behind.
        let cancel = console::watch_ctrl_c()?;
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
            book.clone()
        };

        let mut bar: Option<Progress> = None;
        let mut problem = None;
        let find = || {
            find_or_download(&cancel).unwrap_or_else(|error| {
                problem = Some(error);
                None
            })
        };
        let found = render(&folder, output, &options, &cancel, find, |_, total| {
            step("Rendering", &mut bar, total);
        });
        drop(bar);
        if let Some(problem) = problem {
            return Err(problem);
        }
        let found = found.wrap_err_with(failed)?;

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
            console::warn(&format!(
                "could not render {}: {}\nThe first one: {first}",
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
}
