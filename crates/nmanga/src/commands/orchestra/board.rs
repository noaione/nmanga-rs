//! The nodes of a run with a line for each, while it runs and when it is done.

use std::time::{Duration, Instant};

use ::console::{measure_text_width, truncate_str};
use anstyle::{AnsiColor, Style};
use nmanga_orchestra::{Goal, NodeProgress, Progress, Work, Workflow};

use crate::commands::{elapsed, plural};
use crate::console::{clock, rate, running_bar, sanitize, spinner};

const DONE: Style = AnsiColor::Green.on_default();
const ACTIVE: Style = AnsiColor::Yellow.on_default();
/// For a node that has started, but has no page to work on now.
const WAITING: AnsiColor = AnsiColor::BrightBlue;
/// For a node that was not done when the run ended.
const STOPPED: AnsiColor = AnsiColor::Red;
const NUMBER: Style = AnsiColor::Cyan.on_default();
const GRAY: Style = AnsiColor::BrightBlack.on_default();
/// Lines do not get wider than this, or the times are too far from the names.
const WIDEST: usize = 100;
/// Speeds are left out for less, as they say nothing.
const SHORT: Duration = Duration::from_millis(100);

pub struct Board {
    names: Vec<String>,
    pub progress: Progress,
}

/// Such as `52.0 MPx/s` and `3.3 img/s`, each empty if it is not known. On the GPU only its own
/// time counts, not that of opening the model or of waiting for another node.
fn speeds(work: &Work) -> (String, String) {
    let time = if work.gpu.is_zero() {
        work.worked
    } else {
        work.gpu
    };
    let speed = |amount: f64, unit: &str| {
        if amount == 0.0 || time < SHORT {
            String::new()
        } else {
            rate(amount / time.as_secs_f64(), unit)
        }
    };
    (
        speed(work.pixels as f64 / 1e6, "MPx/s"),
        speed(work.sum() as f64, "img/s"),
    )
}

fn paint(style: Style, text: impl std::fmt::Display) -> String {
    format!("{style}{text}{style:#}")
}

/// Such as `4 color · 161 gray`, or `165 pages`.
fn pages(node: &NodeProgress, passed: &[usize]) -> String {
    if node.outputs.is_empty() {
        return plural(passed.iter().sum(), "page");
    }
    let each: Vec<String> = passed
        .iter()
        .zip(node.outputs)
        .map(|(pages, output)| format!("{pages} {output}"))
        .collect();
    each.join(" · ")
}

fn done(node: &NodeProgress, name: &str, work: &Work, width: usize) -> String {
    let (mark, style) = if work.sum() == 0 {
        (paint(GRAY, "–"), GRAY)
    } else {
        (paint(DONE, "✓"), NUMBER)
    };
    let text = pages(node, &work.passed);
    let used = measure_text_width(name) + measure_text_width(&text) + 6;
    let (pixels, images) = speeds(work);
    let mut end = format!("{:>8}", elapsed(work.took));
    // Speeds are left out if there is no space for them.
    for speed in [format!("{images:>12}  "), format!("{pixels:>13}")] {
        if used + 1 + measure_text_width(&speed) + measure_text_width(&end) <= width {
            end.insert_str(0, &speed);
        }
    }
    let gap = width.saturating_sub(used + measure_text_width(&end)).max(1);
    let (text, end) = (paint(style, text), paint(GRAY, end));
    format!("  {mark} {name}  {text}{}{end}", " ".repeat(gap))
}

/// While its pages arrive. It has no bar, as it only looks at them until all are there.
fn waiting(node: &NodeProgress, name: &str, goal: Goal) -> String {
    let here = match goal.pages {
        Some(goal) => format!("{}/{goal}", node.looked.min(goal)),
        None => node.looked.to_string(),
    };
    paint(
        WAITING.on_default(),
        format!("  · {name}  waits for all pages, {here} here"),
    )
}

/// While it works, or once it has started.
/// `time` is that of the whole run, and `None` if it was stopped.
fn active(
    node: &NodeProgress,
    name: &str,
    goal: Goal,
    time: Option<Duration>,
    width: usize,
) -> String {
    /// The shortest and the longest bar.
    const BAR: std::ops::RangeInclusive<usize> = 10..=36;

    let passed = node.sum();
    let (at, word) = if node.packed > 0 {
        (node.packed, " packed")
    } else {
        (passed, "")
    };
    let mut columns = vec![match goal.pages {
        Some(goal) => format!("{at}/{goal}{word}"),
        None => format!("{}{word}", plural(at, "page")),
    }];
    if node.packed == 0 {
        let run = node.time(Instant::now());
        columns.push(if run < Duration::from_secs(1) {
            elapsed(run)
        } else {
            clock(run)
        });
        if let Some(pages) = goal
            .pages
            .filter(|&pages| time.is_some() && goal.fed && at > 0 && pages >= at)
        {
            let left = run.mul_f64((pages - at) as f64 / at as f64);
            columns.push(format!("eta {}", clock(left)));
        }
        let (pixels, images) = speeds(&Work {
            worked: run,
            ..node.now.clone()
        });
        columns.extend(
            [pixels, images]
                .into_iter()
                .filter(|speed| !speed.is_empty()),
        );
    }
    let (mark, style, color) = match time {
        None => ("✗", STOPPED.on_default(), Some(STOPPED)),
        Some(time) if node.working > 0 => (spinner(time), ACTIVE.bold(), None),
        Some(_) => ("·", WAITING.on_default(), Some(WAITING)),
    };
    let head = format!("  {} {}  ", paint(style, mark), paint(style, name));
    let Some(goal) = goal.pages else {
        return format!("{head}{}", columns.join(" · "));
    };
    // Columns are left out before the bar gets too short.
    let bar = loop {
        let text: usize = columns.iter().map(|column| column.len() + 3).sum();
        let bar = width.saturating_sub(measure_text_width(name) + 6 + 5 + text);
        if bar >= *BAR.start() || columns.len() == 1 {
            break bar.clamp(*BAR.start(), *BAR.end());
        }
        columns.pop();
    };
    let part = 100 * at.min(goal) / goal.max(1);
    let bar = running_bar(at, goal, bar, color);
    format!("{head}{bar} {part:>3}%  {}", columns.join(" · "))
}

impl Board {
    pub fn new(workflow: &Workflow) -> Self {
        let names = workflow.steps.iter();
        Self {
            names: names
                .map(|step| sanitize(&step.name).replace('\n', " "))
                .collect(),
            progress: Progress::new(workflow),
        }
    }

    fn names(&self) -> Vec<String> {
        let widths = self.names.iter().map(|name| measure_text_width(name));
        let widest = widths.max().unwrap_or(0).min(WIDEST / 4);
        let names = self.names.iter().map(|name| {
            let name = truncate_str(name, widest, "…");
            let space = widest - measure_text_width(&name);
            format!("{name}{}", " ".repeat(space))
        });
        names.collect()
    }

    /// The lines while it runs, for a terminal of this height and width.
    pub fn live(&self, time: Duration, (height, width): (usize, usize)) -> String {
        let width = width.min(WIDEST);
        let goals = self.progress.goals();
        let fits = self.progress.0.len() < height;
        let mut lines = Vec::new();
        for ((node, goal), name) in self.progress.0.iter().zip(&goals).zip(self.names()) {
            if goal.reached {
                if fits {
                    lines.push(done(node, &name, &node.now, width));
                }
            } else if node.waits && node.due.is_none() {
                if fits {
                    let line = if node.looked > 0 {
                        waiting(node, &name, *goal)
                    } else {
                        paint(GRAY, format!("  · {name}"))
                    };
                    lines.push(line);
                }
            } else if node.working > 0 || node.looked > 0 || node.sum() > 0 {
                lines.push(active(node, &name, *goal, Some(time), width));
            } else if fits {
                lines.push(paint(GRAY, format!("  · {name}")));
            }
        }
        if !fits {
            let done = goals.iter().filter(|goal| goal.reached).count();
            let text = format!("  {done} of {} nodes are done", self.progress.0.len());
            lines.truncate(height.saturating_sub(2));
            lines.push(paint(GRAY, text));
        }
        lines.join("\n")
    }

    /// The lines when the run ended before all of it was done, for the volume that it was at. `None` if
    /// no page was read.
    pub fn unfinished(&self, width: usize) -> Option<String> {
        if self.progress.0.iter().all(|node| node.sum() == 0) {
            return None;
        }
        let width = width.min(WIDEST);
        let nodes = self
            .progress
            .0
            .iter()
            .zip(self.progress.goals())
            .zip(self.names());
        let lines = nodes.map(|((node, goal), name)| {
            if goal.reached {
                done(node, &name, &node.now, width)
            } else if node.sum() > 0 || node.due.is_some() {
                active(node, &name, goal, None, width)
            } else {
                paint(STOPPED.on_default(), format!("  ✗ {name}  not done"))
            }
        });
        Some(lines.collect::<Vec<_>>().join("\n"))
    }

    /// The lines when all of it is done, with the pages of all volumes.
    pub fn result(mut self, width: usize) -> String {
        self.progress.next_volume();
        let lines = self
            .progress
            .0
            .iter()
            .zip(self.names())
            .map(|(node, name)| done(node, &name, &node.earlier, width.min(WIDEST)));
        lines.collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use nmanga_orchestra::Link;

    use super::*;

    fn node(
        name: &str,
        outputs: &'static [&'static str],
        from: &[(usize, usize)],
    ) -> (String, NodeProgress) {
        let from = from.iter().map(|&(step, output)| Link { step, output });
        let (waits, packs) = (name == "denoise", name == "pack");
        let progress = NodeProgress::new(outputs, from.collect(), waits, packs);
        (name.into(), progress)
    }

    fn board() -> Board {
        let nodes = [
            node("load", &[], &[]),
            node("detect", &["color", "gray"], &[(0, 0)]),
            node("jpeg", &[], &[(1, 0)]),
            node("denoise", &[], &[(1, 1)]),
            node("pack", &[], &[(2, 0), (3, 0)]),
        ];
        let (names, nodes) = nodes.into_iter().unzip();
        let progress = Progress(nodes);
        Board { names, progress }
    }

    /// A page goes through a node.
    fn page(board: &mut Board, step: usize, output: Option<usize>) {
        board.progress.started(step);
        board.progress.stopped(step, Duration::from_millis(500));
        if let Some(output) = output {
            board.progress.passed(step, output);
        }
    }

    fn shown(board: &Board, size: (usize, usize)) -> Vec<String> {
        let text = board.live(Duration::ZERO, size);
        let text = anstream::adapter::strip_str(&text).to_string();
        text.lines().map(str::to_owned).collect()
    }

    #[test]
    fn a_node_has_the_count_of_its_own_pages() {
        let mut board = board();
        assert_eq!(shown(&board, (24, 80))[0], "  · load   ");
        board.progress.due(0, 4);
        (0..4).for_each(|_| board.progress.passed(0, 0));
        page(&mut board, 1, Some(0));
        page(&mut board, 2, Some(0));
        let lines = shown(&board, (24, 80));
        assert!(lines[0].starts_with("  ✓ load     4 pages"), "{lines:#?}");
        assert!(lines[1].contains(" 25%  1/4 · "), "{lines:#?}");
        // The other pages could be in color too.
        assert!(lines[2].starts_with("  · jpeg     1 page · "), "{lines:#?}");

        (0..3).for_each(|_| page(&mut board, 1, Some(1)));
        // They wait for the GPU.
        (0..2).for_each(|_| page(&mut board, 3, None));
        let lines = shown(&board, (24, 80));
        assert!(lines[1].contains("1 color · 3 gray"), "{lines:#?}");
        assert!(lines[2].starts_with("  ✓ jpeg     1 page "), "{lines:#?}");
        assert_eq!(lines[3], "  · denoise  waits for all pages, 2/3 here");
        // It only looks at the next one.
        board.progress.started(3);
        assert_eq!(shown(&board, (24, 80))[3], lines[3]);
        board.progress.stopped(3, Duration::ZERO);
        board.progress.due(3, 3);
        page(&mut board, 3, Some(0));
        let lines = shown(&board, (24, 80));
        assert!(lines[3].contains(" 33%  1/3 · "), "{lines:#?}");
        assert_eq!(lines[4], "  · pack   ");

        (0..2).for_each(|_| page(&mut board, 3, Some(0)));
        (0..4).for_each(|_| page(&mut board, 4, Some(0)));
        (0..3).for_each(|_| board.progress.packed(4));
        let lines = shown(&board, (24, 80));
        assert!(lines[4].ends_with(" 75%  3/4 packed"), "{lines:#?}");
        // Only those that are not done, as the list has to fit.
        let few = shown(&board, (5, 80));
        assert_eq!(few, [&lines[4][..], "  4 of 5 nodes are done"]);
        board.progress.packed(4);
        assert!(board.progress.goals().iter().all(|goal| goal.reached));
    }

    #[test]
    fn the_time_stands_still_without_a_page() {
        let mut board = board();
        let later = Instant::now() + Duration::from_secs(60);
        board.progress.started(2);
        board.progress.started(2);
        board.progress.stopped(2, Duration::ZERO);
        assert!(board.progress.0[2].time(later) > Duration::from_secs(50));
        let line = |board: &Board| board.live(Duration::ZERO, (24, 80));
        assert!(!line(&board).contains(&WAITING.on_default().to_string()));
        board.progress.stopped(2, Duration::ZERO);
        assert!(board.progress.0[2].time(later) < Duration::from_secs(10));
        assert!(line(&board).contains(&WAITING.on_default().to_string()));
    }

    #[test]
    fn a_node_that_counts_its_pages_while_it_loads_keeps_its_time() {
        let mut board = board();
        board.progress.started(0);
        board.progress.due(0, 4);
        let later = Instant::now() + Duration::from_secs(60);
        assert!(board.progress.0[0].time(later) > Duration::from_secs(50));
    }

    #[test]
    fn a_stopped_run_shows_what_was_not_done() {
        let mut board = board();
        assert!(board.unfinished(80).is_none());
        board.progress.due(0, 3);
        (0..3).for_each(|_| board.progress.passed(0, 0));
        page(&mut board, 1, Some(0));
        (0..2).for_each(|_| page(&mut board, 1, Some(1)));
        page(&mut board, 2, Some(0));
        (0..2).for_each(|_| page(&mut board, 3, None));
        board.progress.due(3, 2);
        page(&mut board, 3, Some(0));
        let text = board.unfinished(80).unwrap();
        let text = anstream::adapter::strip_str(&text).to_string();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[2].starts_with("  ✓ jpeg     1 page "), "{text}");
        assert!(lines[3].starts_with("  ✗ denoise  ━"), "{text}");
        assert!(lines[3].contains(" 50%  1/2 · "), "{text}");
        assert!(!lines[3].contains("eta"), "{text}");
        assert_eq!(lines[4], "  ✗ pack     not done");
    }

    #[test]
    fn lines_fit_and_volumes_are_added_up() {
        let mut board = board();
        for _ in 0..2 {
            board.progress.next_volume();
            board.progress.due(0, 3);
            (0..3).for_each(|_| board.progress.passed(0, 0));
            for _ in 0..3 {
                page(&mut board, 1, Some(1));
                board
                    .progress
                    .pixels(1, 5_000_000, Some(Duration::from_millis(500)));
            }
            board.progress.due(3, 3);
            page(&mut board, 3, Some(0));
        }
        for width in [40, 60, 80, 200] {
            for line in shown(&board, (24, width)) {
                assert!(measure_text_width(&line) <= width.min(WIDEST), "{line}");
            }
        }
        let text = anstream::adapter::strip_str(&board.result(80)).to_string();
        assert_eq!(
            text.lines().nth(1).unwrap(),
            format!(
                "  ✓ detect   0 color · 6 gray{:>29}{:>12}{:>10}",
                "10.0 MPx/s", "2.0 img/s", "3.0s"
            )
        );
        assert!(text.contains("  – jpeg     0 pages"), "{text}");
    }
}
