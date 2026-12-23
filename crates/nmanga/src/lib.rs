//! The `nmanga` command line.
//!
//! A library only so that options and helpers no command uses yet are not dead code.

#![forbid(unsafe_code)]

use std::io::Write;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{CommandFactory, FromArgMatches, Parser};

pub mod commands;
pub mod console;
pub mod help;
pub mod options;
pub mod settings;
pub mod shortflags;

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
    /// Enable debug/verbose mode
    #[arg(short, long)]
    pub verbose: bool,

    /// Show the version
    #[arg(short = 'V', long, action = clap::ArgAction::Version)]
    version: Option<bool>,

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
    if let Some(script) = commands::completion::script_from_env() {
        let _ = std::io::stdout().write_all(&script);
        return ExitCode::SUCCESS;
    }

    let command = help::install(Cli::command(), help::terminal_width());
    let args = shortflags::rewrite(&command, std::env::args_os().collect());
    let parsed = command
        .try_get_matches_from(args)
        .and_then(|matches| Cli::from_arg_matches(&matches));
    let cli = match parsed {
        Ok(cli) => cli,
        Err(error) => return report_clap(&error),
    };

    console::set_verbose(cli.verbose);
    match cli.command.run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => report(&error),
    }
}

fn report_clap(error: &clap::Error) -> ExitCode {
    if matches!(
        error.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        let _ = error.print();
    } else {
        // Without clap's colours, which also removes any that came in with an argument.
        let text = error.render().to_string();
        console::error(text.strip_prefix("error: ").unwrap_or(&text).trim_end());
    }
    ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(1))
}

fn report(error: &anyhow::Error) -> ExitCode {
    if error.is::<console::Interrupted>() {
        return ExitCode::from(130);
    }
    let mut text = error.to_string();
    // Most of our errors already repeat their cause.
    for cause in error.chain().skip(1) {
        let cause = cause.to_string();
        if !text.contains(&cause) {
            text = format!("{text}\n{cause}");
        }
    }
    console::error(&text);
    ExitCode::from(if error.is::<UsageError>() { 2 } else { 1 })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_command_is_well_formed() {
        <super::Cli as clap::CommandFactory>::command().debug_assert();
    }
}
