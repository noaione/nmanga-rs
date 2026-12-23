//! Messages, the progress line and questions, as described in `docs/dev/console-output.md`.
//!
//! Results go to stdout through [`info`]. Everything else goes to stderr. Every text is passed
//! through [`sanitize`], because file names end up in them.

use std::io::{IsTerminal, Write, stderr, stdin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use anstyle::{AnsiColor, Style};
use console::measure_text_width;
use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use inquire::validator::Validation;
use inquire::{Confirm, InquireError, Select, Text};

/// How options and commands are written.
pub const NAME: Style = AnsiColor::Cyan.on_default().bold();

static VERBOSE: AtomicBool = AtomicBool::new(false);
/// The progress line, so messages can be printed above it.
static BAR: Mutex<Option<ProgressBar>> = Mutex::new(None);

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

fn bar() -> MutexGuard<'static, Option<ProgressBar>> {
    BAR.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Prints above the progress line, if there is one.
fn print(to: impl FnOnce() -> Box<dyn Write>, text: &str) {
    let print = || {
        // A closed output is no reason to stop working.
        let _ = writeln!(to(), "{text}");
    };
    match &*bar() {
        Some(bar) => bar.suspend(print),
        None => print(),
    }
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

/// Names with an explanation each, below a message.
pub fn rows(rows: &[(String, String)]) {
    let width = rows.iter().map(|(name, _)| measure_text_width(name)).max();
    let width = width.unwrap_or(0);
    for (name, text) in rows {
        let gap = " ".repeat(width - measure_text_width(name));
        let line = format!("{NAME}{}{NAME:#}{gap}  {}", sanitize(name), sanitize(text));
        print(to_stderr, &format!("    {}", line.trim_end()));
    }
}

/// What to do next, below a message.
pub fn hint(text: &str) {
    let dim = Style::new().dimmed();
    print(to_stderr, &format!("  {dim}{}{dim:#}", sanitize(text)));
}

/// The warning for an option that will be removed.
pub fn deprecated(option: &str, preferred: &str) {
    warn(&format!(
        "option `{option}` is deprecated, use {preferred} instead"
    ));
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

/// The progress line. It goes away when dropped, and is not drawn outside a terminal.
pub struct Progress(ProgressBar);

/// Starts the one progress line, such as `● Leveling [===>      ] 47/184`.
pub fn progress(label: &str, total: u64) -> Progress {
    let style = ProgressStyle::with_template("{prefix:.cyan} {msg} [{bar:24}] {pos}/{len}")
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
    let new = ProgressBar::with_draw_target(Some(total), ProgressDrawTarget::stderr())
        .with_style(style)
        .with_prefix("●")
        .with_message(sanitize(label).replace('\n', " "));
    new.tick();
    *bar() = Some(new.clone());
    Progress(new)
}

impl Progress {
    pub fn inc(&self) {
        self.0.inc(1);
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.0.finish_and_clear();
        *bar() = None;
    }
}

/// Ctrl+C or Esc in a question.
#[derive(Debug, thiserror::Error)]
#[error("interrupted")]
pub struct Interrupted;

fn ready(question: &str) -> color_eyre::Result<String> {
    let question = sanitize(question);
    if !(stdin().is_terminal() && stderr().is_terminal()) {
        color_eyre::eyre::bail!(
            "cannot ask \"{question}\", questions are only asked in a terminal"
        );
    }
    Ok(question)
}

fn answer<T>(result: Result<T, InquireError>) -> color_eyre::Result<T> {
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
    answer(
        Text::new(&question)
            .with_default(&default)
            .with_validator(move |input: &str| {
                Ok(match check(input) {
                    Ok(()) => Validation::Valid,
                    Err(problem) => Validation::Invalid(problem.into()),
                })
            })
            .prompt(),
    )
}

/// Asks yes or no.
pub fn confirm(question: &str, default: bool) -> color_eyre::Result<bool> {
    let question = ready(question)?;
    answer(Confirm::new(&question).with_default(default).prompt())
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
    let picked = Select::new(&question, choices)
        .with_starting_cursor(start)
        .with_page_size(12)
        .without_filtering()
        .with_help_message("↑↓ to move, enter to select")
        .raw_prompt();
    Ok(answer(picked)?.index)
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
    fn extra_lines_are_indented() {
        let text = format(AnsiColor::Red, "error", "two pages\nfirst: a\n\n● Done");
        assert_eq!(
            anstream::adapter::strip_str(&text).to_string(),
            "● error: two pages\n  first: a\n\n  ● Done"
        );
    }
}
