//! One module per command. A new one is a module, a variant of [`Command`] and an arm in
//! [`Command::run`].

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use clap::Subcommand;
use color_eyre::eyre::{Report, WrapErr, bail, ensure};
use nmanga_core::archive::{ArchiveError, Image as ArchiveImage, Source, collect_volumes};
use nmanga_core::times::set_file_times;
use tempfile::TempDir;

use crate::settings::SETTINGS;
use crate::{UsageError, console, jobs};

pub mod autosplit;
pub mod calc;
pub mod colorama;
pub mod completion;
pub mod config;
pub mod convert;
pub mod epub;
#[cfg(feature = "gui")]
pub mod gui;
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
    #[cfg(feature = "gui")]
    ("Window", "Commands for using nmanga in a window", &["gui"]),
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
    /// Open the window, for workflows, book files and splitting volumes by hand
    #[cfg(feature = "gui")]
    Gui(gui::Gui),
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
    /// Upscale and denoise images with `.ummodel` packages, on CUDA, HIP, Metal or Vulkan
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
        let needs_config = match &self {
            Self::Config | Self::Update(_) => false,
            // It tells that itself, as there may be no terminal to read it in.
            #[cfg(feature = "gui")]
            Self::Gui(_) => false,
            _ => true,
        };
        if needs_config && let Some(error) = &SETTINGS.error {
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
            #[cfg(feature = "gui")]
            Self::Gui(command) => command.run(),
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

/// The folder itself, or with `recursive` the volumes in it, see [`collect_volumes`]. `output` is not one
/// of them, as it holds what an earlier run has made. Archives have to be [`unpacked`]. They are left out
/// with a warning if the images are changed `in_place`.
fn volumes(
    folder: &Path,
    recursive: bool,
    output: Option<&Path>,
    in_place: bool,
) -> color_eyre::Result<Vec<PathBuf>> {
    if !recursive {
        if in_place {
            ensure!(
                !folder.is_file(),
                UsageError(
                    "only the images of a folder can be changed or moved, not an archive".into()
                )
            );
        }
        return Ok(vec![folder.to_path_buf()]);
    }
    ensure!(
        folder.is_dir(),
        UsageError("`--recursive` is only for a folder, not for an archive".into())
    );
    let made = output.and_then(|output| output.canonicalize().ok());
    let mut found = collect_volumes(folder)?;
    found.retain(|path| path.is_file() || path.canonicalize().ok() != made);
    if in_place {
        let archives: Vec<PathBuf> = found.extract_if(.., |path| path.is_file()).collect();
        if !archives.is_empty() {
            console::warn(&format!(
                "left out {}, as only the images of a folder can be changed or moved: {}",
                plural(archives.len(), "archive"),
                console::few(archives.iter().map(|path| console::file_name(path)))
            ));
        }
        ensure!(
            !found.is_empty(),
            "there are no folders with images in {}",
            folder.display()
        );
    }
    ensure!(
        !found.is_empty(),
        "there are no folders with images, and no cbz, cbr or cb7, in {}",
        folder.display()
    );
    if let Some(output) = output {
        let mut taken = HashMap::new();
        for volume in &found {
            let target = output_for(volume, output, true);
            // Some file systems take `A` and `a` for one folder.
            let key = target.to_string_lossy().to_lowercase();
            if let Some(other) = taken.insert(key, volume) {
                bail!(
                    "{} and {} would both go to {}\nNothing was changed.",
                    console::file_name(other),
                    console::file_name(volume),
                    target.display()
                );
            }
        }
    }
    Ok(found)
}

/// Where the images of a volume go: `output` itself, or with `recursive` a folder in it.
fn output_for(volume: &Path, output: &Path, recursive: bool) -> PathBuf {
    let name = match volume.is_file() {
        true => volume.file_stem(),
        false => volume.file_name(),
    };
    match name.filter(|_| recursive) {
        Some(name) => output.join(name),
        None => output.to_path_buf(),
    }
}

/// The folder with the images of a volume. Those of an archive are unpacked until the second value is
/// dropped. What is wrong with an archive is shown right away, as the others may still be done.
fn unpacked(volume: &Path) -> color_eyre::Result<(PathBuf, Option<TempDir>)> {
    if !volume.is_file() {
        return Ok((volume.to_path_buf(), None));
    }
    let name = console::file_name(volume);
    let result = unpack(volume);
    if let Err(error) = &result
        && !error.is::<console::Interrupted>()
        && !error.is::<UsageError>()
    {
        console::warn(&format!("cannot unpack {name}: {error:#}"));
        bail!("could not unpack {name}");
    }
    result.map(|(folder, temp)| (folder, Some(temp)))
}

/// Opens a folder or an archive, treating unknown formats as a usage error.
fn open_source(path: &Path) -> color_eyre::Result<Source> {
    match Source::open(path) {
        Ok(source) => Ok(source),
        Err(error @ ArchiveError::Unknown { .. }) => Err(UsageError(error.to_string()).into()),
        Err(error) => Err(error.into()),
    }
}

/// Reads an image's bytes from `source` when it comes from an archive.
fn read_source_bytes(source: &Mutex<Source>, image: &ArchiveImage) -> color_eyre::Result<Vec<u8>> {
    Ok(source
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .read(image)?)
}

/// Opens an image from `source` directly (from disk for a folder, or from memory for an archive)
/// and counts its pixels for [`jobs::run`].
fn open_from_source(
    source: &Mutex<Source>,
    image: &ArchiveImage,
) -> color_eyre::Result<nmanga_image::codec::Image> {
    match &image.path {
        Some(path) => Ok(jobs::open(path)?),
        None => Ok(jobs::open_bytes(read_source_bytes(source, image)?)?),
    }
}

fn unpack(archive: &Path) -> color_eyre::Result<(PathBuf, TempDir)> {
    let temp = TempDir::new()?;
    // Messages name the folder, which is the archive to whoever reads them.
    let folder = temp.path().join(archive.file_name().unwrap_or_default());
    fs::create_dir(&folder)?;
    let time = fs::metadata(archive)?.modified()?;
    let mut source = open_source(archive)?;
    source.unpack_in(temp.path());
    let images = source.images();
    let source = Mutex::new(source);
    let written = jobs::run("Unpacking", &images, 1, |image| {
        // It is whatever the archive says.
        let name = OsStr::new(&image.file_name);
        ensure!(
            Path::new(name).file_name() == Some(name) && !image.file_name.contains('\0'),
            "{} cannot be the name of a file",
            image.name
        );
        let taken = source
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take(image)?;
        let to = folder.join(name);
        // Two images can have the same name in different folders of the archive.
        taken
            .save(&to)
            .wrap_err_with(|| format!("cannot write {}", image.name))?;
        set_file_times(&to, time)?;
        Ok(())
    })?;
    written.into_iter().collect::<color_eyre::Result<()>>()?;
    Ok((folder, temp))
}

/// The images of a folder in natural order, with a warning if there are none. Those of an archive are
/// named as if it was a folder.
fn images_in(folder: &Path) -> color_eyre::Result<Vec<PathBuf>> {
    let source = open_source(folder).map_err(|error| {
        if error.is::<UsageError>() {
            error
        } else {
            error.wrap_err(format!("cannot look for images in {}", folder.display()))
        }
    })?;
    let images: Vec<PathBuf> = source
        .images()
        .iter()
        .map(|image| {
            let path = image.path.clone();
            path.unwrap_or_else(|| folder.join(&image.file_name))
        })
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
