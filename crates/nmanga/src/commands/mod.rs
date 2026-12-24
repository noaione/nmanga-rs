//! One module per command. A new one is a module, a variant of [`Command`] and an arm in
//! [`Command::run`].

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::Subcommand;
use color_eyre::eyre::{Report, WrapErr, ensure};
use nmanga_core::archive::{Source, collect_all_comics};

use crate::console;
use crate::settings::SETTINGS;

pub mod autosplit;
#[cfg(feature = "epub-render")]
mod browser;
pub mod calc;
pub mod colorama;
pub mod completion;
pub mod config;
pub mod convert;
pub mod epub;
pub mod levels;
pub mod lookup;
pub mod manualsplit;
pub mod merge;
pub mod optimize;
pub mod orchestra;
pub mod pack;
pub mod pdf;
#[cfg(feature = "pgrt")]
pub mod pgrt;
pub mod posterize;
pub mod questions;
pub mod releases;
#[cfg(feature = "epub-render")]
pub mod render;
#[cfg(feature = "self-update")]
mod self_update;
pub mod shiftname;
pub mod simulate;
pub mod spreads;
pub mod tag;
pub mod timewizard;
pub mod unsize;
pub mod update;
pub mod version;

/// How the commands are grouped in the help: the group, what it is for, and its commands. A command
/// in none of them is listed last.
pub const GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "Analyze",
        "Commands for analyzing and processing images",
        &["lookup", "calc"],
    ),
    (
        "Auto Processing",
        "Commands for automatically analyzing and processing images",
        &["orchestra", "autolevel2", "autoposterize"],
    ),
    #[cfg(feature = "pgrt")]
    (
        "ML Processing",
        "Commands for processing images using machine learning models",
        &["pgrt"],
    ),
    (
        "Archive Processing",
        "Commands for processing EPUB and PDF files",
        &["epub", "pdf"],
    ),
    (
        "Release Management",
        "Commands for managing manga releases and archives",
        &[
            "releases",
            "releasesch",
            "tag",
            "rawtag",
            "strip",
            "shiftname",
            "timewizard",
        ],
    ),
    (
        "Packing Utilities",
        "Commands for packing and managing manga archives",
        &["pack", "packepub", "packcomment"],
    ),
    (
        "Splitting Utilities",
        "Commands for splitting manga releases",
        &["autosplit", "manualsplit", "merge"],
    ),
    (
        "Image Utilities",
        "Commands for optimizing and converting images",
        &[
            "forcegray",
            "posterize",
            "rescale",
            "rescale2",
            "spreads",
            "jpegify",
            "jxlify",
            "optimize",
            "mixmatch",
            "imops",
        ],
    ),
    (
        "Configuration",
        "Commands for configuring nmanga",
        &["config", "install-completion", "update", "version"],
    ),
];

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Stretch the shades of images so that ink is black and paper is white
    Autolevel2(levels::Autolevel2),
    /// Reduce the shades of gray pages to the ones that are used, so that fewer bits are enough
    Autoposterize(posterize::Autoposterize),
    /// Automatically split volumes into chapters using regex
    Autosplit(autosplit::Autosplit),
    /// Calculate image and book measurements
    #[command(subcommand, arg_required_else_help = true)]
    Calc(calc::Calc),
    /// Configure nmanga CLI
    Config,
    /// EPUB operation toolsets
    #[command(subcommand, arg_required_else_help = true)]
    Epub(epub::Epub),
    /// Force convert all images in a directory to grayscale.
    Forcegray(convert::Forcegray),
    /// Image operations commands
    #[command(subcommand, arg_required_else_help = true)]
    Imops(convert::Imops),
    /// Install shell completion for the current user shell
    InstallCompletion,
    /// Convert images to JPEG to save space
    Jpegify(convert::Jpegify),
    /// Convert images to JXL to save space
    Jxlify(convert::Jxlify),
    /// Lookup information from files or directories
    #[command(subcommand, arg_required_else_help = true)]
    Lookup(lookup::Lookup),
    /// Manually split volumes into chapters using multiple modes
    Manualsplit(manualsplit::Manualsplit),
    /// Merge chapters together into a single chapter, deleting the originals
    Merge(merge::Merge),
    /// Mix and match images from two directories, taking the smaller one of each pair
    Mixmatch(convert::Mixmatch),
    /// Optimize PNG and JPEG images without touching their pixels
    Optimize(optimize::Optimize),
    /// Orchestrator for manga processing
    #[command(subcommand, arg_required_else_help = true)]
    Orchestra(orchestra::Orchestra),
    /// Pack a release to an archive.
    Pack(pack::Pack),
    /// Comment an archive file.
    Packcomment(pack::Packcomment),
    /// Pack a release to an epub archive.
    Packepub(pack::Packepub),
    /// PDF operation toolsets
    #[command(subcommand, arg_required_else_help = true)]
    Pdf(pdf::Pdf),
    /// Reduce images to gray with a fixed number of shades
    Posterize(posterize::Posterize),
    /// Tag images with a title and an email of your choice
    Rawtag(tag::Rawtag),
    /// Prepare a release of a manga series
    Releases(releases::Releases),
    /// Prepare a release of a manga chapter
    Releasesch(releases::Releasesch),
    /// Quickly do renaming using padded start number
    Shiftname(shiftname::Shiftname),
    /// Simulate a progress bar for testing purposes
    #[command(hide = true)]
    SimulateProgress(simulate::SimulateProgress),
    /// Rescale images in a directory using various algorithms.
    Rescale(convert::Rescale),
    /// Rescale images using separate kernels for color and gray pages.
    Rescale2(convert::Rescale2),
    /// Manage spreads from a directory of images
    #[command(subcommand, arg_required_else_help = true)]
    Spreads(spreads::Spreads),
    /// Upscale and denoise images with `.ummodel` packages, on CUDA, HIP or Vulkan
    #[cfg(feature = "pgrt")]
    #[command(subcommand, arg_required_else_help = true, alias = "umzi")]
    Pgrt(pgrt::Pgrt),
    /// Strip all metadata from images
    Strip(tag::Strip),
    /// Tag images with metadata
    Tag(tag::Tag),
    /// Uh oh, a time wizard is here to modify your file timestamp
    Timewizard(timewizard::Timewizard),
    /// Update nmanga to the newest release
    Update(update::Update),
    /// Show nmanga version information
    Version,
}

impl Command {
    pub fn run(self) -> color_eyre::Result<()> {
        // `config` is how a broken config gets replaced, and an update could be what fixes it.
        // Everything else stops, as in the
        // Python version, so that no command quietly works with the wrong defaults.
        if !matches!(self, Self::Config | Self::Update(_))
            && let Some(error) = &SETTINGS.error
        {
            let help = format!("{error}\nFix the file, or run `nmanga config` to replace it.");
            return Err(Report::new(error).wrap_err(help));
        }
        if let Some(path) = nmanga_core::config::default_path() {
            console::debug(&format!("Using the config at {}", path.display()));
        }
        match self {
            Self::Autolevel2(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Autoposterize(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Posterize(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Autosplit(command) => timed(|| command.run()),
            Self::Calc(command) => command.run(),
            Self::Epub(command) => timed(|| command.run()),
            Self::Config => config::run(),
            Self::InstallCompletion => completion::install(),
            Self::Manualsplit(command) => timed(|| command.run()),
            Self::Merge(command) => timed(|| command.run()),
            Self::Pack(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Packcomment(command) => timed(|| command.run()),
            Self::Packepub(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Releases(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Releasesch(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Shiftname(command) => timed(|| command.run()),
            Self::SimulateProgress(command) => timed(|| command.run()),
            Self::Forcegray(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Jpegify(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Jxlify(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Mixmatch(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Optimize(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Rawtag(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Rescale(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Rescale2(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Strip(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Tag(command) => {
                warn_if_first_time();
                timed(|| command.run())
            }
            Self::Lookup(command) => timed(|| command.run()),
            Self::Orchestra(command) => command.run(),
            Self::Imops(command) => timed(|| command.run()),
            Self::Spreads(command) => timed(|| command.run()),
            #[cfg(feature = "pgrt")]
            Self::Pgrt(command) => timed(|| command.run()),
            Self::Pdf(command) => timed(|| command.run()),
            Self::Timewizard(command) => timed(|| command.run()),
            Self::Update(command) => timed(|| command.run()),
            Self::Version => version::run(),
        }
    }
}

/// `check_config_first` in the Python version.
pub fn warn_if_first_time() {
    if SETTINGS.config.is_first_time {
        console::warn("first time setup not complete, please run `nmanga config`");
    }
}

/// `time_program` in the Python version: says how long a command that worked has taken.
pub fn timed(command: impl FnOnce() -> color_eyre::Result<()>) -> color_eyre::Result<()> {
    let start = Instant::now();
    command()?;
    let worked = start.elapsed().saturating_sub(console::waited());
    console::done(&format!("Done in {}", elapsed(worked)));
    Ok(())
}

/// The folder itself, or with `recursive` the folders in it. `output` is not one of them, as it
/// holds what an earlier run has made.
fn folders(
    folder: &Path,
    recursive: bool,
    output: Option<&Path>,
) -> color_eyre::Result<Vec<PathBuf>> {
    if !recursive {
        return Ok(vec![folder.to_path_buf()]);
    }
    let output = output.and_then(|output| output.canonicalize().ok());
    let mut found = collect_all_comics(folder)?;
    found.retain(|path| path.is_dir() && path.canonicalize().ok() != output);
    ensure!(
        !found.is_empty(),
        "there are no folders in {}",
        folder.display()
    );
    Ok(found)
}

/// The images of a folder in natural order, with a warning if there are none.
fn images_in(folder: &Path) -> color_eyre::Result<Vec<PathBuf>> {
    let source = Source::open(folder)
        .wrap_err_with(|| format!("cannot look for images in {}", folder.display()))?;
    let images: Vec<PathBuf> = source
        .images()
        .iter()
        .filter_map(|image| image.path.clone())
        .collect();
    if images.is_empty() {
        console::warn(&format!("there are no images in {}", folder.display()));
    }
    Ok(images)
}

/// An image that something did not work for, and why.
type Failure<'a> = (&'a Path, String);

/// Such as `could not tag 2 images: a.gif, b.gif`, with the reason of the first one.
fn warn_failed(verb: &str, failed: &[Failure]) {
    if let Some((_, first)) = failed.first() {
        console::warn(&format!(
            "could not {verb} {}: {}\nThe first one: {first}",
            plural(failed.len(), "image"),
            console::few(failed.iter().map(|(path, _)| console::file_name(path)))
        ));
    }
}

/// Like [`warn_failed`], and then fails if there were any among the `total`.
fn check_failed(verb: &str, failed: &[(PathBuf, String)], total: usize) -> color_eyre::Result<()> {
    let list: Vec<Failure> = failed
        .iter()
        .map(|(path, error)| (path.as_path(), error.clone()))
        .collect();
    warn_failed(verb, &list);
    ensure!(
        failed.is_empty(),
        "could not {verb} {} of {}",
        failed.len(),
        plural(total, "image")
    );
    Ok(())
}

/// `1 page`, `2 pages`.
pub fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// Where files go that can be made or downloaded again.
#[cfg(any(feature = "pgrt", feature = "epub-render"))]
fn local_folder() -> Option<std::path::PathBuf> {
    let parent = if cfg!(windows) {
        "AppData/Local"
    } else {
        ".cache"
    };
    Some(std::env::home_dir()?.join(parent).join("nmanga"))
}

/// `6.2s`, or `1h2m3s` from a minute on. Less than a second is in `ms`, and less than one of those in
/// `µs`.
fn elapsed(time: Duration) -> String {
    let seconds = time.as_secs();
    if time.is_zero() {
        return "0s".to_owned();
    }
    // What rounds up to 1000 is one of the next unit.
    if time < Duration::from_nanos(999_950) {
        return format!("{:.1}µs", time.as_secs_f64() * 1e6);
    }
    if time < Duration::from_micros(999_950) {
        return format!("{:.1}ms", time.as_secs_f64() * 1e3);
    }
    if seconds < 60 {
        return format!("{:.1}s", time.as_secs_f64());
    }
    [
        (seconds / 86400, "d"),
        (seconds / 3600 % 24, "h"),
        (seconds / 60 % 60, "m"),
        (seconds % 60, "s"),
    ]
    .iter()
    .filter(|(amount, _)| *amount > 0)
    .map(|(amount, unit)| format!("{amount}{unit}"))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_in_a_group() {
        let root = <crate::Cli as clap::CommandFactory>::command();
        for command in root.get_subcommands() {
            let name = command.get_name();
            assert!(
                command.is_hide_set() || GROUPS.iter().any(|(_, _, names)| names.contains(&name)),
                "{name}"
            );
        }
    }

    #[test]
    fn elapsed_time() {
        assert_eq!(elapsed(Duration::ZERO), "0s");
        assert_eq!(elapsed(Duration::from_nanos(320_440)), "320.4µs");
        assert_eq!(elapsed(Duration::from_micros(1_000)), "1.0ms");
        assert_eq!(elapsed(Duration::from_micros(49_960)), "50.0ms");
        assert_eq!(elapsed(Duration::from_nanos(999_960)), "1.0ms");
        assert_eq!(elapsed(Duration::from_millis(320)), "320.0ms");
        assert_eq!(elapsed(Duration::from_micros(999_960)), "1.0s");
        assert_eq!(elapsed(Duration::from_millis(6249)), "6.2s");
        assert_eq!(elapsed(Duration::from_secs(60)), "1m");
        assert_eq!(elapsed(Duration::from_secs(90_061)), "1d1h1m1s");
    }
}
