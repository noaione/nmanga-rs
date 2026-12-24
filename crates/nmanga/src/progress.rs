//! The progress lines, drawn like those of the Python version but thinner:
//!
//! ```text
//! ✓ Tagging      ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  10/10   9.7 it/s 0:00:01 0:00:00
//! ⠹ Packing      ━━━━━━━━━━━━╸─────────────────  38/92   9.6 it/s 0:00:03 0:00:05
//! ⠧ Converting   ━━━━╸──────────────  38/92   9.6 it/s  44.4 MPx/s 0:00:03 0:00:05
//! ⠼ Looking      ───────━━━━───────────────────   92/?   9.6 it/s 0:00:09
//! ```
//!
//! A finished line stays below the messages while others are running. With the last one, all of them
//! become normal output.

use std::io::Write;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anstyle::{Ansi256Color, AnsiColor, Color, Style};
use console::{Term, measure_text_width, truncate_str};
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};

use crate::console::sanitize;
use crate::terminal;

static BARS: LazyLock<MultiProgress> =
    LazyLock::new(|| MultiProgress::with_draw_target(ProgressDrawTarget::stderr()));
static LINES: Mutex<Lines> = Mutex::new(Lines {
    bars: Vec::new(),
    running: 0,
});
/// The widest label. Not in [`LINES`], which is locked while lines are drawn.
static LABEL_WIDTH: AtomicUsize = AtomicUsize::new(0);

struct Lines {
    bars: Vec<Line>,
    running: usize,
}

#[derive(Clone)]
struct Line {
    label: Arc<str>,
    bar: ProgressBar,
    end: Arc<End>,
    /// Those of the images it has done, if it works on any.
    pixels: Arc<AtomicU64>,
}

/// How a line ended, and how long it took.
type End = OnceLock<(Outcome, Duration)>;

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Complete,
    Stopped,
}

/// A progress line, which ends when this is dropped. It is not drawn outside a terminal.
pub struct Progress(Line);

/// Lines that stay below the messages, until this is dropped.
pub struct Live(ProgressBar);

/// Lets `print` write above the lines.
pub(crate) fn suspend(print: impl FnOnce()) {
    BARS.suspend(print);
}

/// Shows what `draw` makes, again and again. It gets the time since the start, and how many lines and
/// columns the terminal has.
pub fn live(
    draw: impl Fn(Duration, (usize, usize)) -> String + Clone + Send + Sync + 'static,
) -> Live {
    let rows = move |state: &ProgressState, out: &mut dyn std::fmt::Write| {
        let (height, width) = Term::stderr().size();
        let text = draw(state.elapsed(), (height.into(), width.into()));
        for (at, line) in text.lines().enumerate() {
            let line = truncate_str(line, width.into(), "…");
            let _ = write!(out, "{}{}", if at > 0 { "\n" } else { "" }, colored(&line));
        }
    };
    let style = ProgressStyle::with_template("{rows}")
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .with_key("rows", rows);
    let bar = ProgressBar::with_draw_target(None, ProgressDrawTarget::hidden()).with_style(style);
    terminal::keep_drawn();
    let bar = BARS.add(bar);
    bar.enable_steady_tick(Duration::from_millis(80));
    Live(bar)
}

impl Drop for Live {
    fn drop(&mut self) {
        self.0.finish_and_clear();
        BARS.remove(&self.0);
        terminal::restore();
    }
}

/// Without the colors if they are turned off.
fn colored(text: &str) -> String {
    if console::colors_enabled_stderr() {
        text.to_owned()
    } else {
        anstream::adapter::strip_str(text).to_string()
    }
}

/// The turning mark of what runs.
pub fn spinner(elapsed: Duration) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(elapsed.as_millis() / 80 % FRAMES.len() as u128) as usize]
}

/// Starts a progress line below those that are there. `total` is `None` when it is not known.
pub fn start(label: &str, total: Option<u64>) -> Progress {
    let label: Arc<str> = sanitize(label).replace('\n', " ").into();
    let end = Arc::new(End::new());
    let pixels = Arc::new(AtomicU64::new(0));
    let width = measure_text_width(&label);
    let row = {
        let (label, end, pixels) = (label.clone(), end.clone(), pixels.clone());
        move |state: &ProgressState, out: &mut dyn std::fmt::Write| {
            let row = Row {
                label: &label,
                label_width: LABEL_WIDTH.load(Ordering::Relaxed),
                position: state.pos(),
                total: state.len(),
                pixels: pixels.load(Ordering::Relaxed),
                speed: state.per_sec(),
                elapsed: state.elapsed(),
                remaining: state.eta(),
                outcome: None,
            };
            let _ = out.write_str(&row.ended(&end).show());
        }
    };
    let style = ProgressStyle::with_template("{row}")
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .with_key("row", row);
    // Complete before it is added, because it can be drawn from then on.
    let bar = ProgressBar::with_draw_target(total, ProgressDrawTarget::hidden()).with_style(style);

    let mut lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
    let bar = BARS.add(bar);
    if LABEL_WIDTH.fetch_max(width, Ordering::Relaxed) < width {
        // The others have to line up with this one.
        lines.bars.iter().for_each(|line| line.bar.tick());
    }
    // shortcut: every line stays until the last one ends, limit it when a command starts one for
    // each page.
    let line = Line {
        label,
        bar,
        end,
        pixels,
    };
    lines.bars.push(line.clone());
    lines.running += 1;
    let bar = &line.bar;
    bar.tick();
    bar.enable_steady_tick(Duration::from_millis(80));
    Progress(line)
}

impl Progress {
    /// Of an image that is done, before [`Self::inc`].
    pub fn add_pixels(&self, pixels: u64) {
        self.0.pixels.fetch_add(pixels, Ordering::Relaxed);
    }

    pub fn inc(&self) {
        self.0.bar.inc(1);
        if self.is_complete() {
            self.finish(Outcome::Complete);
        }
    }

    fn is_complete(&self) -> bool {
        let bar = &self.0.bar;
        bar.length().is_some_and(|total| bar.position() >= total)
    }

    fn finish(&self, outcome: Outcome) {
        let Line { bar, end, .. } = &self.0;
        if end.set((outcome, bar.elapsed())).is_ok() {
            bar.abandon();
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let complete = self.is_complete() || self.0.bar.length().is_none();
        self.finish(if complete {
            Outcome::Complete
        } else {
            Outcome::Stopped
        });
        let mut lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
        lines.running -= 1;
        if lines.running == 0 {
            let mut text = String::new();
            for line in lines.bars.drain(..) {
                let Line {
                    label,
                    bar,
                    end,
                    pixels,
                } = line;
                let row = Row {
                    label: &label,
                    label_width: LABEL_WIDTH.load(Ordering::Relaxed),
                    position: bar.position(),
                    total: bar.length(),
                    pixels: pixels.load(Ordering::Relaxed),
                    speed: 0.0,
                    elapsed: Duration::ZERO,
                    remaining: Duration::ZERO,
                    outcome: None,
                };
                text.push_str(row.ended(&end).show().trim_end());
                text.push('\n');
                bar.finish_and_clear();
                BARS.remove(&bar);
            }
            LABEL_WIDTH.store(0, Ordering::Relaxed);
            if Term::stderr().is_term() {
                suspend(|| {
                    let _ = std::io::stderr().write_all(text.as_bytes());
                });
            }
        }
    }
}

struct Row<'a> {
    label: &'a str,
    label_width: usize,
    position: u64,
    total: Option<u64>,
    pixels: u64,
    /// Per second.
    speed: f64,
    elapsed: Duration,
    remaining: Duration,
    outcome: Option<Outcome>,
}

impl Row<'_> {
    /// With the time and the speed it had when it ended, if it did.
    fn ended(mut self, end: &End) -> Self {
        if let Some((outcome, elapsed)) = end.get() {
            self.outcome = Some(*outcome);
            self.elapsed = *elapsed;
            self.speed = self.position as f64 / elapsed.as_secs_f64().max(0.001);
            self.remaining = Duration::ZERO;
        }
        self
    }

    fn show(&self) -> String {
        colored(&self.draw(usize::from(Term::stderr().size().1)))
    }

    fn draw(&self, width: usize) -> String {
        /// The shortest bar. Columns after it are left out to keep it.
        const MIN_BAR: usize = 10;

        let color = |color: AnsiColor| color.on_default();
        let paint = |style: Style, text: &str| format!("{style}{text}{style:#}");
        let mark = match self.outcome {
            Some(Outcome::Complete) => paint(color(AnsiColor::Green), "✓"),
            Some(Outcome::Stopped) => paint(color(AnsiColor::Red), "✗"),
            None => paint(color(AnsiColor::Green), spinner(self.elapsed)),
        };
        let label_width = self.label_width.min(width / 3);
        let label = truncate_str(self.label, label_width, "…");
        let padding = " ".repeat(label_width.saturating_sub(measure_text_width(&label)));

        let total = self.total.map_or("?".to_owned(), |total| total.to_string());
        let remaining = match self.total {
            Some(_) => clock(self.remaining),
            None => String::new(),
        };
        let mut columns = vec![
            (
                AnsiColor::Green,
                format!("{:>7}", format!("{}/{total}", self.position)),
            ),
            (
                AnsiColor::Magenta,
                format!("{:>10}", format!("{:.1} it/s", self.speed)),
            ),
            (AnsiColor::Yellow, clock(self.elapsed)),
            (AnsiColor::Cyan, format!("{remaining:7}")),
        ];
        if self.pixels > 0 {
            let each = self.pixels as f64 / self.position.max(1) as f64;
            let text = rate(each * self.speed / 1e6, "MPx/s");
            columns.insert(2, (AnsiColor::Magenta, format!("{text:>11}")));
        }
        let bar_width = loop {
            let used: usize = columns.iter().map(|(_, text)| text.len() + 1).sum();
            // The mark, the label and the space after each.
            let bar = width.saturating_sub(used + label_width + 3);
            if bar >= MIN_BAR {
                break bar;
            }
            // The speed in pixels goes first, as the others say more.
            if columns.len() == 5 {
                columns.remove(2);
            } else if columns.pop().is_none() {
                break bar;
            }
        };
        let columns: String = columns
            .iter()
            .map(|(style, text)| format!(" {}", paint(color(*style), text)))
            .collect();
        format!("{mark} {label}{padding} {}{columns}", self.bar(bar_width))
    }

    fn bar(&self, width: usize) -> String {
        bar(self.outcome, self.position, self.total, self.elapsed, width)
    }
}

/// The bar of something that runs, on its own. `waiting` is the color if it has nothing to do.
pub fn running_bar(
    position: usize,
    total: usize,
    width: usize,
    waiting: Option<AnsiColor>,
) -> String {
    let part = position as f64 / total.max(1) as f64;
    let head = waiting.unwrap_or(AnsiColor::Yellow);
    partial_bar(part, width, waiting.unwrap_or(AnsiColor::Cyan), Some(head))
}

/// A bar that is not full. `head` is the color of its end, if it still moves.
fn partial_bar(part: f64, width: usize, color: AnsiColor, head: Option<AnsiColor>) -> String {
    let filled = ((width as f64 * part) as usize).min(width);
    let running = usize::from(head.is_some() && filled < width);
    [
        paint(bright(color), "━", filled),
        paint(bright(head.unwrap_or(color)), "╸", running),
        paint(REST, "─", width - filled - running),
    ]
    .concat()
}

/// What of a bar is not done.
const REST: Style = Style::new().fg_color(Some(Color::Ansi256(Ansi256Color(239))));

fn bright(color: AnsiColor) -> Style {
    color.on_default().bold()
}

fn paint(style: Style, text: &str, count: usize) -> String {
    format!("{style}{}{style:#}", text.repeat(count))
}

fn bar(
    outcome: Option<Outcome>,
    position: u64,
    total: Option<u64>,
    elapsed: Duration,
    width: usize,
) -> String {
    let head = bright(AnsiColor::Yellow);
    match (outcome, total) {
        (Some(Outcome::Complete), _) => paint(bright(AnsiColor::Green), "━", width),
        (None, None) => {
            // A piece that moves, and comes back on the left while it leaves on the right.
            let pulse = (width / 8).max(3).min(width);
            let speed = pulse.div_ceil(2) as f64;
            let start = (elapsed.as_secs_f64() * speed) as usize % width.max(1);
            let wrapped = (start + pulse).saturating_sub(width);
            [
                paint(head, "━", wrapped),
                paint(REST, "─", start - wrapped),
                paint(head, "━", pulse - wrapped),
                paint(REST, "─", width - start - (pulse - wrapped)),
            ]
            .concat()
        }
        (outcome, total) => {
            let part = position as f64 / total.unwrap_or(1).max(1) as f64;
            match outcome {
                None => partial_bar(part, width, AnsiColor::Cyan, Some(AnsiColor::Yellow)),
                Some(_) => partial_bar(part, width, AnsiColor::Red, None),
            }
        }
    }
}

/// Such as `52.0 MPx/s` or `142 MPx/s`.
pub fn rate(speed: f64, unit: &str) -> String {
    let digits = usize::from(speed < 100.0);
    format!("{speed:.digits$} {unit}")
}

/// Such as `0:01:05`.
pub fn clock(time: Duration) -> String {
    let seconds = time.as_secs();
    format!(
        "{}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(position: u64, total: Option<u64>, outcome: Option<Outcome>, width: usize) -> String {
        row_of(position, total, outcome, width, 0)
    }

    fn row_of(
        position: u64,
        total: Option<u64>,
        outcome: Option<Outcome>,
        width: usize,
        pixels: u64,
    ) -> String {
        let row = Row {
            label: "Packing",
            label_width: 9,
            position,
            total,
            pixels,
            speed: 9.64,
            elapsed: Duration::from_secs(71),
            remaining: Duration::from_secs(3),
            outcome,
        };
        anstream::adapter::strip_str(&row.draw(width)).to_string()
    }

    #[test]
    fn rows_fill_the_width() {
        let complete = Some(Outcome::Complete);
        for (row, expected) in [
            (
                row(5, Some(10), None, 60),
                "⠧ Packing   ━━━━━━╸──────    5/10   9.6 it/s 0:01:11 0:00:03",
            ),
            (
                row(10, Some(10), complete, 60),
                "✓ Packing   ━━━━━━━━━━━━━   10/10   9.6 it/s 0:01:11 0:00:03",
            ),
            (
                row(5, Some(10), Some(Outcome::Stopped), 60),
                "✗ Packing   ━━━━━━───────    5/10   9.6 it/s 0:01:11 0:00:03",
            ),
            (
                row(92, None, None, 60),
                "⠧ Packing   ━━──────────━    92/?   9.6 it/s 0:01:11        ",
            ),
            (
                row(5, Some(10), None, 40),
                "⠧ Packing   ━━━━━━━━━━╸─────────    5/10",
            ),
            (
                row_of(5, Some(10), None, 80, 25_000_000),
                "⠧ Packing   ━━━━━━━━━━╸──────────    5/10   9.6 it/s  48.2 MPx/s 0:01:11 0:00:03",
            ),
            // Not at the cost of what the others have.
            (
                row_of(5, Some(10), None, 60, 25_000_000),
                "⠧ Packing   ━━━━━━╸──────    5/10   9.6 it/s 0:01:11 0:00:03",
            ),
        ] {
            assert_eq!(row, expected);
        }
    }

    #[test]
    fn any_width_and_position_can_be_drawn() {
        // Nobody can read less than this.
        for width in 12..90 {
            for (position, total) in [(0, Some(0)), (0, Some(9)), (20, Some(9)), (7, None)] {
                for pixels in [0, 1 << 40] {
                    let row = row_of(position, total, None, width, pixels);
                    assert!(measure_text_width(&row) <= width, "{width}: {row}");
                }
            }
        }
    }
}
