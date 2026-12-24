//! The `nmanga` command line.
//!
//! A library only so that options and helpers no command uses yet are not dead code.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io::Write;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser};

pub mod commands;
pub mod console;
#[cfg(any(feature = "epub-render", feature = "self-update"))]
mod download;
pub mod help;
pub mod jobs;
pub mod options;
mod progress;
pub mod report;
pub mod settings;
pub mod shortflags;
mod table;
mod terminal;
pub mod usage;

#[derive(Debug, Parser)]
#[command(
    name = "nmanga",
    about = "nmanga is a CLI tool to post/pre-process manga releases.",
    version = concat!("v", env!("CARGO_PKG_VERSION"), " - Created by ", "noaione"),
    disable_version_flag = true,
    disable_help_subcommand = true,
    arg_required_else_help = true,
    // The last one wins, as in the Python version.
    args_override_self = true
)]
pub struct Cli {
    /// Show the version and exit
    #[arg(short = 'V', long, action = clap::ArgAction::Version)]
    version: Option<bool>,

    /// Enable debug/verbose mode
    #[arg(short, long)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: commands::Command,
}

/// A mistake in how a command was called that only shows up while it runs. Exit code 2.
#[derive(Debug)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

/// Parses the arguments of this process and runs the command.
pub fn run() -> ExitCode {
    if let Err(error) = report::install() {
        console::warn(&format!("errors will have less detail: {error}"));
    }
    if let Some(script) = commands::completion::script_from_env() {
        let _ = std::io::stdout().write_all(&script);
        return ExitCode::SUCCESS;
    }

    let mut command = help::install(Cli::command(), help::terminal_width());
    let args = shortflags::rewrite(&command, std::env::args_os().collect());
    let parsed = command
        .try_get_matches_from_mut(&args)
        .and_then(|matches| Cli::from_arg_matches(&matches));
    let cli = match parsed {
        Ok(cli) => cli,
        Err(error) => return report_clap(&command, &args, &error),
    };

    console::set_verbose(cli.verbose);
    match cli.command.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if error.is::<UsageError>() {
                usage::header(&command, &args);
            }
            report::show(&error)
        }
    }
}

fn report_clap(command: &clap::Command, args: &[OsString], error: &clap::Error) -> ExitCode {
    if matches!(
        error.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        let _ = error.print();
    } else {
        usage::show(command, args, error);
    }
    ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(1))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_is_well_formed() {
        <super::Cli as clap::CommandFactory>::command().debug_assert();
    }
}
