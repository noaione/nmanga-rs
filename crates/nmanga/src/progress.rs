//! The progress lines, drawn like those of the Python version but thinner:
//!
//! ```text
//! ✓ Tagging      ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━  10/10   9.7 it/s 0:00:01 0:00:00
//! ⠹ Packing      ━━━━━━━━━━━━╸─────────────────  38/92   9.6 it/s 0:00:03 0:00:05
//! ⠼ Looking      ───────━━━━───────────────────   92/?   9.6 it/s 0:00:09
//! ```
//!
//! A finished line stays while others are running. All of them go away with the last one, because
//! a message then says what was done.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use anstyle::{Ansi256Color, AnsiColor, Style};
use console::{Term, measure_text_width, truncate_str};
use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressState, ProgressStyle};

use crate::console::sanitize;

static BARS: LazyLock<MultiProgress> =
    LazyLock::new(|| MultiProgress::with_draw_target(ProgressDrawTarget::stderr()));
static LINES: Mutex<Lines> = Mutex::new(Lines {
    bars: Vec::new(),
    running: 0,
});
/// The widest label. Not in [`LINES`], which is locked while lines are drawn.
static LABEL_WIDTH: AtomicUsize = AtomicUsize::new(0);

struct Lines {
    bars: Vec<ProgressBar>,
    running: usize,
}

/// How a line ended, and how long it took.
type End = OnceLock<(Outcome, Duration)>;

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Complete,
    Stopped,
}

/// A progress line, which ends when this is dropped. It is not drawn outside a terminal.
pub struct Progress {
    bar: ProgressBar,
    end: Arc<End>,
}

/// Lets `print` write above the lines.
pub(crate) fn suspend(print: impl FnOnce()) {
    BARS.suspend(print);
}

/// Starts a progress line below those that are there. `total` is `None` when it is not known.
pub fn start(label: &str, total: Option<u64>) -> Progress {
    let label = sanitize(label).replace('\n', " ");
    let end = Arc::new(End::new());
    let width = measure_text_width(&label);
    let row = {
        let end = end.clone();
        move |state: &ProgressState, out: &mut dyn std::fmt::Write| {
            let ended = end.get();
            let row = Row {
                label: &label,
                label_width: LABEL_WIDTH.load(Ordering::Relaxed),
                position: state.pos(),
                total: state.len(),
                speed: state.per_sec(),
                elapsed: ended.map_or_else(|| state.elapsed(), |(_, elapsed)| *elapsed),
                remaining: state.eta(),
                outcome: ended.map(|(outcome, _)| *outcome),
            };
            let mut text = row.draw(usize::from(Term::stderr().size().1));
            if !console::colors_enabled_stderr() {
                text = anstream::adapter::strip_str(&text).to_string();
            }
            let _ = out.write_str(&text);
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
        lines.bars.iter().for_each(ProgressBar::tick);
    }
    // shortcut: every line stays until the last one ends, limit it when a command starts one for
    // each page.
    lines.bars.push(bar.clone());
    lines.running += 1;
    bar.tick();
    bar.enable_steady_tick(Duration::from_millis(80));
    Progress { bar, end }
}

impl Progress {
    pub fn inc(&self) {
        self.bar.inc(1);
        if self.is_complete() {
            self.finish(Outcome::Complete);
        }
    }

    fn is_complete(&self) -> bool {
        self.bar
            .length()
            .is_some_and(|total| self.bar.position() >= total)
    }

    fn finish(&self, outcome: Outcome) {
        if self.end.set((outcome, self.bar.elapsed())).is_ok() {
            self.bar.abandon();
        }
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        let complete = self.is_complete() || self.bar.length().is_none();
        self.finish(if complete {
            Outcome::Complete
        } else {
            Outcome::Stopped
        });
        let mut lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
        lines.running -= 1;
        if lines.running == 0 {
            for bar in lines.bars.drain(..) {
                bar.finish_and_clear();
                BARS.remove(&bar);
            }
            LABEL_WIDTH.store(0, Ordering::Relaxed);
        }
    }
}

struct Row<'a> {
    label: &'a str,
    label_width: usize,
    position: u64,
    total: Option<u64>,
    /// Per second.
    speed: f64,
    elapsed: Duration,
    remaining: Duration,
    outcome: Option<Outcome>,
}

impl Row<'_> {
    fn draw(&self, width: usize) -> String {
        /// The shortest bar. Columns after it are left out to keep it.
        const MIN_BAR: usize = 10;
        const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

        let color = |color: AnsiColor| color.on_default();
        let paint = |style: Style, text: &str| format!("{style}{text}{style:#}");
        let mark = match self.outcome {
            Some(Outcome::Complete) => paint(color(AnsiColor::Green), "✓"),
            Some(Outcome::Stopped) => paint(color(AnsiColor::Red), "✗"),
            None => {
                let frame = self.elapsed.as_millis() / 80 % SPINNER.len() as u128;
                paint(color(AnsiColor::Green), SPINNER[frame as usize])
            }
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
        let bar_width = loop {
            let used: usize = columns.iter().map(|(_, text)| text.len() + 1).sum();
            // The mark, the label and the space after each.
            let bar = width.saturating_sub(used + label_width + 3);
            if bar >= MIN_BAR || columns.pop().is_none() {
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
        let bright = |color: AnsiColor| color.on_default().bold();
        let rest = Style::new().fg_color(Some(Ansi256Color(239).into()));
        let paint = |style: Style, text: &str, count: usize| {
            format!("{style}{}{style:#}", text.repeat(count))
        };
        let head = bright(AnsiColor::Yellow);
        match (self.outcome, self.total) {
            (Some(Outcome::Complete), _) => paint(bright(AnsiColor::Green), "━", width),
            (None, None) => {
                // A piece that moves, and comes back on the left while it leaves on the right.
                let pulse = (width / 8).max(3).min(width);
                let speed = pulse.div_ceil(2) as f64;
                let start = (self.elapsed.as_secs_f64() * speed) as usize % width.max(1);
                let wrapped = (start + pulse).saturating_sub(width);
                [
                    paint(head, "━", wrapped),
                    paint(rest, "─", start - wrapped),
                    paint(head, "━", pulse - wrapped),
                    paint(rest, "─", width - start - (pulse - wrapped)),
                ]
                .concat()
            }
            (outcome, total) => {
                let part = self.position as f64 / total.unwrap_or(1).max(1) as f64;
                let filled = ((width as f64 * part) as usize).min(width);
                let running = usize::from(outcome.is_none() && filled < width);
                let color = match outcome {
                    None => AnsiColor::Cyan,
                    Some(_) => AnsiColor::Red,
                };
                [
                    paint(bright(color), "━", filled),
                    paint(head, "╸", running),
                    paint(rest, "─", width - filled - running),
                ]
                .concat()
            }
        }
    }
}

/// Such as `0:01:05`.
fn clock(time: Duration) -> String {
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
        let row = Row {
            label: "Packing",
            label_width: 9,
            position,
            total,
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
        ] {
            assert_eq!(row, expected);
        }
    }

    #[test]
    fn any_width_and_position_can_be_drawn() {
        // Nobody can read less than this.
        for width in 12..90 {
            for (position, total) in [(0, Some(0)), (0, Some(9)), (20, Some(9)), (7, None)] {
                let row = row(position, total, None, width);
                assert!(measure_text_width(&row) <= width, "{width}: {row}");
            }
        }
    }
}
