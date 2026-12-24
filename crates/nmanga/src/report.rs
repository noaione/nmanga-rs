//! How errors and crashes are shown.
//!
//! An error is what went wrong, its causes, and the line of code that gave up. With
//! `RUST_BACKTRACE` set it is the full report of `color-eyre` instead.

use std::error::Error;
use std::fmt;
use std::io::{Write, stderr};
use std::panic::Location;
use std::process::ExitCode;

use color_eyre::config::{HookBuilder, Theme};
use color_eyre::eyre::{self, EyreHandler, Report};
use nmanga_core::cancel::Cancelled;

use crate::commands::epub::Differences;
use crate::{UsageError, console};

/// The handler of `color-eyre`, which does not give out the location it keeps.
struct Handler {
    inner: Box<dyn EyreHandler>,
    location: Option<&'static Location<'static>>,
}

impl EyreHandler for Handler {
    fn debug(&self, error: &(dyn Error + 'static), f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.inner.debug(error, f)
    }

    fn track_caller(&mut self, location: &'static Location<'static>) {
        self.location = Some(location);
        self.inner.track_caller(location);
    }
}

/// Call once, before anything can fail.
pub fn install() -> eyre::Result<()> {
    // `color-eyre` colours its output even when it goes to a file.
    let colored = anstream::AutoStream::choice(&stderr()) != anstream::ColorChoice::Never;
    let (panic, error) = HookBuilder::new()
        .theme(if colored { Theme::dark() } else { Theme::new() })
        .display_env_section(false)
        .try_into_hooks()?;
    panic.install();
    let hook = error.into_eyre_hook();
    eyre::set_hook(Box::new(move |error| {
        Box::new(Handler {
            inner: hook(error),
            location: None,
        })
    }))?;
    Ok(())
}

/// Shows why a command failed, and gives its exit code.
pub fn show(error: &Report) -> ExitCode {
    if error.is::<console::Interrupted>() {
        return ExitCode::from(130);
    }
    if error.chain().any(|cause| cause.is::<Cancelled>()) {
        console::skipped("Stopped");
        return ExitCode::from(130);
    }
    if error.is::<Differences>() {
        return ExitCode::FAILURE;
    }
    if error.is::<UsageError>() {
        console::error(&error.to_string());
        return ExitCode::from(2);
    }
    if std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0") {
        let text = keep_colors(&format!("{error:?}"));
        let _ = writeln!(anstream::stderr(), "{}", text.trim_start_matches('\n'));
    } else {
        console::error(&summary(error));
    }
    ExitCode::FAILURE
}

fn summary(error: &Report) -> String {
    let mut text = error.to_string();
    // Most of our errors already repeat their cause.
    for cause in error.chain().skip(1) {
        let cause = cause.to_string();
        if !text.contains(&cause) {
            text.push_str(&format!("\ncaused by: {cause}"));
        }
    }
    let handler = error.handler().downcast_ref::<Handler>();
    if let Some(location) = handler.and_then(|handler| handler.location) {
        text.push_str(&format!("\nat {}:{}", location.file(), location.line()));
    }
    text
}

/// [`console::sanitize`], except for colour codes. A file name can then colour the report, but
/// not move the cursor or do anything else.
fn keep_colors(text: &str) -> String {
    let mut out = String::new();
    let mut parts = text.split("\x1b[");
    out.push_str(&console::sanitize(parts.next().unwrap_or_default()));
    for part in parts {
        let codes = part.trim_start_matches(|c: char| c.is_ascii_digit() || c == ';');
        if codes.starts_with('m') {
            out.push_str("\x1b[");
        }
        out.push_str(&console::sanitize(part));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_colour_codes_are_kept() {
        assert_eq!(
            keep_colors("a\x1b[1;31mb\x1b[0m\x1b[2Jc\x1b]0;title\x07"),
            "a\x1b[1;31mb\x1b[0m2Jc\u{fffd}]0;title\u{fffd}"
        );
    }
}
