//! One module per command. A new one is a module, a variant of [`Command`] and an arm in
//! [`Command::run`].

use std::time::{Duration, Instant};

use clap::Subcommand;
use color_eyre::eyre::Report;

use crate::console;
use crate::settings::SETTINGS;

pub mod autosplit;
pub mod calc;
pub mod completion;
pub mod config;
pub mod manualsplit;
pub mod merge;
pub mod pack;
pub mod questions;
pub mod releases;
pub mod shiftname;
pub mod simulate;
pub mod tag;
pub mod timewizard;
pub mod version;

/// How the commands are grouped in the help: the group, what it is for, and its commands. A command
/// in none of them is listed last.
pub const GROUPS: &[(&str, &str, &[&str])] = &[
    (
        "Analyze",
        "Commands for analyzing and processing images",
        &["calc"],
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
        "Configuration",
        "Commands for configuring nmanga",
        &["config", "install-completion", "version"],
    ),
];

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Automatically split volumes into chapters using regex
    Autosplit(autosplit::Autosplit),
    /// Calculate image and book measurements
    #[command(subcommand, arg_required_else_help = true)]
    Calc(calc::Calc),
    /// Configure nmanga CLI
    Config,
    /// Install shell completion for the current user shell
    InstallCompletion,
    /// Manually split volumes into chapters using multiple modes
    Manualsplit(manualsplit::Manualsplit),
    /// Merge chapters together into a single chapter, deleting the originals
    Merge(merge::Merge),
    /// Pack a release to an archive.
    Pack(pack::Pack),
    /// Comment an archive file.
    Packcomment(pack::Packcomment),
    /// Pack a release to an epub archive.
    Packepub(pack::Packepub),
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
    /// Strip all metadata from images
    Strip(tag::Strip),
    /// Tag images with metadata
    Tag(tag::Tag),
    /// Uh oh, a time wizard is here to modify your file timestamp
    Timewizard(timewizard::Timewizard),
    /// Show nmanga version information
    Version,
}

impl Command {
    pub fn run(self) -> color_eyre::Result<()> {
        // `config` is how a broken config gets replaced. Everything else stops, as in the
        // Python version, so that no command quietly works with the wrong defaults.
        if !matches!(self, Self::Config)
            && let Some(error) = &SETTINGS.error
        {
            let help = format!("{error}\nFix the file, or run `nmanga config` to replace it.");
            return Err(Report::new(error).wrap_err(help));
        }
        if let Some(path) = nmanga_core::config::default_path() {
            console::debug(&format!("Using the config at {}", path.display()));
        }
        match self {
            Self::Autosplit(command) => timed(|| command.run()),
            Self::Calc(command) => command.run(),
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
            Self::Rawtag(command) => {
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
            Self::Timewizard(command) => timed(|| command.run()),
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

/// `1 page`, `2 pages`.
pub fn plural(count: usize, noun: &str) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{count} {noun}{s}")
}

/// `6.2s`, or `1h2m3s` from a minute on.
fn elapsed(time: Duration) -> String {
    let seconds = time.as_secs();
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
        assert_eq!(elapsed(Duration::from_millis(6249)), "6.2s");
        assert_eq!(elapsed(Duration::from_secs(60)), "1m");
        assert_eq!(elapsed(Duration::from_secs(90_061)), "1d1h1m1s");
    }
}
