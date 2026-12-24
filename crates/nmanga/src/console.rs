//! Messages and questions, as described in `docs/dev/console-output.md`.
//!
//! Results go to stdout through [`info`]. Everything else goes to stderr. Every text is passed
//! through [`sanitize`], because file names end up in them.

use std::io::{IsTerminal, Write, stderr, stdin, stdout};
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anstyle::{AnsiColor, Style};
use color_eyre::eyre::WrapErr;
use inquire::validator::Validation;
use inquire::{Confirm, InquireError, MultiSelect, Select, Text};
use nmanga_core::cancel::CancelToken;

use crate::help::terminal_width;

pub use crate::progress::{
    Live, Progress, clock, live, rate, running_bar, spinner, start as progress,
};
pub use crate::table::Cell;

static VERBOSE: AtomicBool = AtomicBool::new(false);
/// In milliseconds, see [`waited`].
static WAITED: AtomicU64 = AtomicU64::new(0);
/// Replaces control characters, so that text cannot move the cursor, recolour or retitle the
/// terminal. New lines stay.
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\n' => c,
            '\t' => ' ',
            c if c.is_control() => char::REPLACEMENT_CHARACTER,
            c => c,
        })
        .collect()
}

/// A dot, then the text. Further lines are indented, so a file name with a new line in it
/// cannot pass for a message of its own.
fn format(color: AnsiColor, word: &str, text: &str) -> String {
    let dot = Style::new().fg_color(Some(color.into()));
    let text = sanitize(text).replace('\n', "\n  ");
    let word = if word.is_empty() {
        String::new()
    } else {
        let bold = dot.bold();
        format!("{bold}{word}:{bold:#} ")
    };
    format!("{dot}●{dot:#} {word}{text}")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Prints above the progress lines. Threads can do this at the same time.
fn print(to: impl FnOnce() -> Box<dyn Write>, text: &str) {
    crate::progress::suspend(|| {
        // A closed output is no reason to stop working.
        let _ = writeln!(to(), "{text}");
    });
}

fn to_stderr() -> Box<dyn Write> {
    Box::new(anstream::stderr())
}

fn message(color: AnsiColor, word: &str, text: &str) {
    print(to_stderr, &format(color, word, text));
}

/// What was asked for, or what is about to happen. This is the only one on stdout.
pub fn info(text: &str) {
    let text = format(AnsiColor::Blue, "", text);
    print(|| Box::new(anstream::stdout()), &text);
}

/// [`info`] for text that is styled already. Anything in it from outside has to be sanitized first.
pub(crate) fn styled_info(text: &str) {
    let text = text.replace('\n', "\n  ");
    let text = format!("{} {text}", format(AnsiColor::Blue, "", ""));
    print(|| Box::new(anstream::stdout()), &text);
}

/// [`info`] with rows under it, which are as wide as they need to be outside a terminal.
pub fn table(title: &str, headers: &[&str], rows: &[Vec<Cell>]) {
    const INDENT: &str = "\n  ";
    let width = stdout()
        .is_terminal()
        .then(|| terminal_width().saturating_sub(INDENT.len() - 1));
    let rows = crate::table::draw(headers, rows, width).replace('\n', INDENT);
    let text = format!("{}{INDENT}{rows}", format(AnsiColor::Blue, "", title));
    print(|| Box::new(anstream::stdout()), &text);
}

/// A part of a result that is styled already, on stdout. Anything in it from outside has to be
/// sanitized first.
pub(crate) fn result(text: &str) {
    print(|| Box::new(anstream::stdout()), text);
}

/// Something was done.
pub fn done(text: &str) {
    message(AnsiColor::Green, "", text);
}

/// Something was left as it is.
pub fn skipped(text: &str) {
    message(AnsiColor::BrightBlack, "", text);
}

pub fn warn(text: &str) {
    message(AnsiColor::Yellow, "warning", text);
}

/// What is wrong on the first line, then where, whether anything changed and what to do.
pub fn error(text: &str) {
    message(AnsiColor::Red, "error", text);
}

/// Text that is styled already, on stderr. Anything in it from outside has to be sanitized first.
pub(crate) fn styled(text: &str) {
    print(to_stderr, text);
}

/// [`error`] for text that is styled already.
pub(crate) fn styled_error(text: &str) {
    let text = text.replace('\n', "\n  ");
    print(
        to_stderr,
        &format!("{} {text}", format(AnsiColor::Red, "error", "")),
    );
}

/// The warning for an option that will be removed.
pub fn deprecated(option: &str, preferred: &str) {
    warn(&format!(
        "option `{option}` is deprecated, use {preferred} instead"
    ));
}

/// The last part of a path, which is what a message needs when the folder is known.
pub fn file_name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}

/// The first few names of many, as `a, b, c and 2 more`.
pub fn few(mut names: impl ExactSizeIterator<Item = String>) -> String {
    let shown: Vec<String> = names.by_ref().take(3).collect();
    let shown = shown.join(", ");
    match names.len() {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

pub fn set_verbose(verbose: bool) {
    VERBOSE.store(verbose, Ordering::Relaxed);
}

/// Only shown with `--verbose`.
pub fn debug(text: &str) {
    if VERBOSE.load(Ordering::Relaxed) {
        message(AnsiColor::BrightBlack, "", text);
    }
}

/// Ctrl+C, or Esc in a question.
#[derive(Debug, thiserror::Error)]
#[error("interrupted")]
pub struct Interrupted;

/// The token that Ctrl+C cancels, so that a command can clean up. The second one stops the program at
/// once.
pub fn watch_ctrl_c() -> color_eyre::Result<CancelToken> {
    static TOKEN: LazyLock<CancelToken> = LazyLock::new(CancelToken::default);
    let watched = ctrlc::set_handler(|| {
        if TOKEN.is_cancelled() {
            crate::terminal::restore();
            std::process::exit(130);
        }
        TOKEN.cancel();
        skipped("Stopping, press Ctrl+C again to not wait for it");
    });
    match watched {
        Ok(()) | Err(ctrlc::Error::MultipleHandlers) => Ok(TOKEN.clone()),
        Err(error) => Err(error).wrap_err("cannot watch for Ctrl+C"),
    }
}

/// Says what became of the work that Ctrl+C stopped, and gives the error to end with.
pub fn stopped(rest: &str) -> color_eyre::Report {
    skipped(&format!("Stopped, {rest}"));
    Interrupted.into()
}

/// How long questions have waited for an answer so far.
pub fn waited() -> Duration {
    Duration::from_millis(WAITED.load(Ordering::Relaxed))
}

fn ready(question: &str) -> color_eyre::Result<String> {
    let question = sanitize(question);
    if !(stdin().is_terminal() && stderr().is_terminal()) {
        color_eyre::eyre::bail!(
            "cannot ask \"{question}\", questions are only asked in a terminal"
        );
    }
    Ok(question)
}

fn answer<T>(ask: impl FnOnce() -> Result<T, InquireError>) -> color_eyre::Result<T> {
    let start = Instant::now();
    let result = ask();
    let waited = u64::try_from(start.elapsed().as_millis()).unwrap_or_default();
    WAITED.fetch_add(waited, Ordering::Relaxed);
    result.map_err(|error| match error {
        InquireError::OperationCanceled | InquireError::OperationInterrupted => Interrupted.into(),
        error => error.into(),
    })
}

/// Asks for a line of text. `check` says what is wrong with an answer.
pub fn text(
    question: &str,
    default: &str,
    check: fn(&str) -> Result<(), &'static str>,
) -> color_eyre::Result<String> {
    let question = ready(question)?;
    let default = sanitize(default);
    let mut prompt = Text::new(&question).with_validator(move |input: &str| {
        Ok(match check(input) {
            Ok(()) => Validation::Valid,
            Err(problem) => Validation::Invalid(problem.into()),
        })
    });
    // An empty default would let Enter past the check.
    if !default.is_empty() {
        prompt = prompt.with_default(&default);
    }
    answer(|| prompt.prompt())
}

/// Asks yes or no.
pub fn confirm(question: &str, default: bool) -> color_eyre::Result<bool> {
    let question = ready(question)?;
    answer(|| Confirm::new(&question).with_default(default).prompt())
}

/// Asks to pick one of `choices`, starting on `start`, and returns its index.
pub fn select<T: AsRef<str>>(
    question: &str,
    choices: &[T],
    start: usize,
) -> color_eyre::Result<usize> {
    let question = ready(question)?;
    let choices: Vec<String> = choices
        .iter()
        .map(|choice| sanitize(choice.as_ref()))
        .collect();
    let prompt = Select::new(&question, choices)
        .with_starting_cursor(start)
        .with_page_size(12)
        .without_filtering()
        .with_help_message("↑↓ to move, enter to select");
    Ok(answer(|| prompt.raw_prompt())?.index)
}

/// Asks to pick any number of `choices`, and returns their indexes.
pub fn pick<T: AsRef<str>>(question: &str, choices: &[T]) -> color_eyre::Result<Vec<usize>> {
    let question = ready(question)?;
    let choices: Vec<String> = choices
        .iter()
        .map(|choice| sanitize(choice.as_ref()))
        .collect();
    let prompt = MultiSelect::new(&question, choices)
        .with_page_size(12)
        .without_filtering()
        .with_help_message("↑↓ to move, space to pick, enter when done");
    let picked = answer(|| prompt.raw_prompt())?;
    Ok(picked.into_iter().map(|choice| choice.index).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_codes_are_replaced() {
        assert_eq!(
            sanitize("a\x1b]0;title\x07\r\u{9b}2J\x7f\tb\nc ねこ"),
            "a\u{fffd}]0;title\u{fffd}\u{fffd}\u{fffd}2J\u{fffd} b\nc ねこ"
        );
    }

    #[test]
    fn only_a_few_names_are_shown() {
        let few_of = |names: &str| {
            let names: Vec<String> = names.split(' ').map(str::to_owned).collect();
            few(names.into_iter())
        };
        // A chapter title may hold a slash, so names are not read as paths.
        assert_eq!(few_of("AC/DC b"), "AC/DC, b");
        assert_eq!(few_of("a b c d e"), "a, b, c and 2 more");
    }

    #[test]
    fn extra_lines_are_indented() {
        let text = format(AnsiColor::Red, "error", "two pages\nfirst: a\n\n● Done");
        assert_eq!(
            anstream::adapter::strip_str(&text).to_string(),
            "● error: two pages\n  first: a\n\n  ● Done"
        );
    }
}
