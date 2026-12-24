//! The nodes of a run with a line for each, while it runs and when it is done.

use std::time::{Duration, Instant};

use ::console::{measure_text_width, truncate_str};
use anstyle::{AnsiColor, Style};
use nmanga_orchestra::{Link, Workflow};

use crate::commands::{elapsed, plural};
use crate::console::{clock, running_bar, sanitize, spinner};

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

pub struct Board(Vec<Node>);

/// The numbers are those of the volume that runs.
struct Node {
    name: String,
    outputs: &'static [&'static str],
    from: Vec<Link>,
    /// Whether it starts only when all of its pages have arrived.
    waits: bool,
    /// Whether it packs what it took at the end.
    packs: bool,
    /// On how many pages it works now.
    working: usize,
    /// How often it was done with a page. More than have left while it waits for all of them.
    looked: usize,
    /// How many pages will leave, if it says so itself.
    due: Option<usize>,
    /// The pages that left each output.
    passed: Vec<usize>,
    packed: usize,
    /// Its part of the run.
    took: Duration,
    /// Since when it works, if it does right now.
    since: Option<Instant>,
    /// How long it worked before that on the pages that leave, without the time it had none.
    worked: Duration,
    /// Of the volumes before this one.
    earlier: (Vec<usize>, Duration),
}

/// How many pages will leave a node, and whether they all have.
#[derive(Clone, Copy)]
struct Goal {
    pages: Option<usize>,
    reached: bool,
    /// Whether all of its pages are there. If not, its speed is that of the nodes before it.
    fed: bool,
}

fn paint(style: Style, text: impl std::fmt::Display) -> String {
    format!("{style}{text}{style:#}")
}

fn speed(pages: usize, time: Duration) -> String {
    if pages == 0 || time < SHORT {
        return String::new();
    }
    format!("{:.1} img/s", pages as f64 / time.as_secs_f64())
}

impl Node {
    /// How long it has worked. It stands still while there is no page to work on.
    fn time(&self, now: Instant) -> Duration {
        self.worked + self.since.map_or(Duration::ZERO, |since| now - since)
    }

    fn sum(&self) -> usize {
        self.passed.iter().sum()
    }

    /// Such as `4 color · 161 gray`, or `165 pages`.
    fn pages(&self, passed: &[usize]) -> String {
        if self.outputs.is_empty() {
            return plural(passed.iter().sum(), "page");
        }
        let each: Vec<String> = passed
            .iter()
            .zip(self.outputs)
            .map(|(pages, output)| format!("{pages} {output}"))
            .collect();
        each.join(" · ")
    }

    fn done(&self, name: &str, passed: &[usize], took: Duration, width: usize) -> String {
        let pages: usize = passed.iter().sum();
        let (mark, style) = if pages == 0 {
            (paint(GRAY, "–"), GRAY)
        } else {
            (paint(DONE, "✓"), NUMBER)
        };
        let text = self.pages(passed);
        let used = measure_text_width(name) + measure_text_width(&text) + 6;
        let mut end = format!("{:>8}", elapsed(took));
        if used + 24 <= width {
            end = format!("{:>12}  {end}", speed(pages, took));
        }
        let gap = width.saturating_sub(used + measure_text_width(&end)).max(1);
        let (text, end) = (paint(style, text), paint(GRAY, end));
        format!("  {mark} {name}  {text}{}{end}", " ".repeat(gap))
    }

    /// While its pages arrive. It has no bar, as it only looks at them until all are there.
    fn waiting(&self, name: &str, goal: Goal) -> String {
        let here = match goal.pages {
            Some(goal) => format!("{}/{goal}", self.looked.min(goal)),
            None => self.looked.to_string(),
        };
        paint(
            WAITING.on_default(),
            format!("  · {name}  waits for all pages, {here} here"),
        )
    }

    /// While it works, or once it has started.
    /// `time` is that of the whole run, and `None` if it was stopped.
    fn active(&self, name: &str, goal: Goal, time: Option<Duration>, width: usize) -> String {
        /// The shortest and the longest bar.
        const BAR: std::ops::RangeInclusive<usize> = 10..=36;

        let passed = self.sum();
        let (at, word) = if self.packed > 0 {
            (self.packed, " packed")
        } else {
            (passed, "")
        };
        let mut columns = vec![match goal.pages {
            Some(goal) => format!("{at}/{goal}{word}"),
            None => format!("{}{word}", plural(at, "page")),
        }];
        if self.packed == 0 {
            let run = self.time(Instant::now());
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
                columns.extend(Some(speed(at, run)).filter(|speed| !speed.is_empty()));
            }
        }
        let (mark, style, color) = match time {
            None => ("✗", STOPPED.on_default(), Some(STOPPED)),
            Some(time) if self.working > 0 => (spinner(time), ACTIVE.bold(), None),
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
}

impl Board {
    pub fn new(workflow: &Workflow) -> Self {
        let nodes = workflow.steps.iter().map(|step| {
            let outputs = vec![0; step.kind.outputs.len().max(1)];
            Node {
                name: sanitize(&step.name).replace('\n', " "),
                outputs: step.kind.outputs,
                from: step.from.clone(),
                waits: step.waits(),
                packs: step.kind.name == "save_archive",
                working: 0,
                looked: 0,
                due: None,
                passed: outputs.clone(),
                packed: 0,
                took: Duration::ZERO,
                since: None,
                worked: Duration::ZERO,
                earlier: (outputs, Duration::ZERO),
            }
        });
        Self(nodes.collect())
    }

    /// Starts again with the pages of another volume.
    pub fn next_volume(&mut self) {
        for node in &mut self.0 {
            for (all, pages) in node.earlier.0.iter_mut().zip(&mut node.passed) {
                *all += std::mem::take(pages);
            }
            node.earlier.1 += std::mem::take(&mut node.took);
            (node.looked, node.packed) = (0, 0);
            (node.due, node.since, node.worked) = (None, None, Duration::ZERO);
        }
    }

    pub fn due(&mut self, step: usize, pages: usize) {
        let node = &mut self.0[step];
        node.due = Some(pages);
        // It has only looked at them until now.
        (node.since, node.worked) = (None, Duration::ZERO);
    }

    pub fn started(&mut self, step: usize) {
        let node = &mut self.0[step];
        node.working += 1;
        node.since.get_or_insert_with(Instant::now);
    }

    pub fn stopped(&mut self, step: usize, took: Duration) {
        let node = &mut self.0[step];
        node.working -= 1;
        if node.working == 0 {
            node.worked = node.time(Instant::now());
            node.since = None;
        }
        node.looked += 1;
        node.took += took;
    }

    pub fn passed(&mut self, step: usize, output: usize) {
        self.0[step].passed[output] += 1;
    }

    pub fn packed(&mut self, step: usize) {
        self.0[step].packed += 1;
    }

    /// A step comes after those it reads.
    fn goals(&self) -> Vec<Goal> {
        let mut goals: Vec<Goal> = Vec::with_capacity(self.0.len());
        for node in &self.0 {
            let arrive = || {
                let links = node.from.iter().map(|link| {
                    let (from, goal) = (&self.0[link.step], goals[link.step]);
                    match from.outputs {
                        [] => goal.pages,
                        // Nobody knows where a page goes before it was looked at.
                        _ => goal.reached.then(|| from.passed[link.output]),
                    }
                });
                links.sum::<Option<usize>>()
            };
            let pages = match (node.due, &node.from[..]) {
                (None, []) => None,
                (due, _) => due.or_else(arrive),
            };
            let reached = pages == Some(node.sum())
                && node.working == 0
                && !(node.packs && node.packed < node.sum());
            let fed = node.due.is_some() || node.from.iter().all(|link| goals[link.step].reached);
            goals.push(Goal {
                pages,
                reached,
                fed,
            });
        }
        goals
    }

    fn names(&self) -> Vec<String> {
        let widths = self.0.iter().map(|node| measure_text_width(&node.name));
        let widest = widths.max().unwrap_or(0).min(WIDEST / 4);
        let names = self.0.iter().map(|node| {
            let name = truncate_str(&node.name, widest, "…");
            let space = widest - measure_text_width(&name);
            format!("{name}{}", " ".repeat(space))
        });
        names.collect()
    }

    /// The lines while it runs, for a terminal of this height and width.
    pub fn live(&self, time: Duration, (height, width): (usize, usize)) -> String {
        let width = width.min(WIDEST);
        let goals = self.goals();
        let fits = self.0.len() < height;
        let mut lines = Vec::new();
        for ((node, goal), name) in self.0.iter().zip(&goals).zip(self.names()) {
            if goal.reached {
                if fits {
                    lines.push(node.done(&name, &node.passed, node.took, width));
                }
            } else if node.waits && node.due.is_none() {
                if fits {
                    let line = if node.looked > 0 {
                        node.waiting(&name, *goal)
                    } else {
                        paint(GRAY, format!("  · {name}"))
                    };
                    lines.push(line);
                }
            } else if node.working > 0 || node.looked > 0 || node.sum() > 0 {
                lines.push(node.active(&name, *goal, Some(time), width));
            } else if fits {
                lines.push(paint(GRAY, format!("  · {name}")));
            }
        }
        if !fits {
            let done = goals.iter().filter(|goal| goal.reached).count();
            let text = format!("  {done} of {} nodes are done", self.0.len());
            lines.truncate(height.saturating_sub(2));
            lines.push(paint(GRAY, text));
        }
        lines.join("\n")
    }

    /// The lines when the run ended before all of it was done, for the volume that it was at. `None` if
    /// no page was read.
    pub fn unfinished(&self, width: usize) -> Option<String> {
        if self.0.iter().all(|node| node.sum() == 0) {
            return None;
        }
        let width = width.min(WIDEST);
        let nodes = self.0.iter().zip(self.goals()).zip(self.names());
        let lines = nodes.map(|((node, goal), name)| {
            if goal.reached {
                node.done(&name, &node.passed, node.took, width)
            } else if node.sum() > 0 || node.due.is_some() {
                node.active(&name, goal, None, width)
            } else {
                paint(STOPPED.on_default(), format!("  ✗ {name}  not done"))
            }
        });
        Some(lines.collect::<Vec<_>>().join("\n"))
    }

    /// The lines when all of it is done, with the pages of all volumes.
    pub fn result(mut self, width: usize) -> String {
        self.next_volume();
        let lines = self.0.iter().zip(self.names()).map(|(node, name)| {
            let (passed, took) = &node.earlier;
            node.done(&name, passed, *took, width.min(WIDEST))
        });
        lines.collect::<Vec<_>>().join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, outputs: &'static [&'static str], from: &[(usize, usize)]) -> Node {
        Node {
            name: name.into(),
            outputs,
            from: from
                .iter()
                .map(|&(step, output)| Link { step, output })
                .collect(),
            waits: name == "denoise",
            packs: name == "pack",
            working: 0,
            looked: 0,
            due: None,
            passed: vec![0; outputs.len().max(1)],
            packed: 0,
            took: Duration::ZERO,
            since: None,
            worked: Duration::ZERO,
            earlier: (vec![0; outputs.len().max(1)], Duration::ZERO),
        }
    }

    fn board() -> Board {
        Board(vec![
            node("load", &[], &[]),
            node("detect", &["color", "gray"], &[(0, 0)]),
            node("jpeg", &[], &[(1, 0)]),
            node("denoise", &[], &[(1, 1)]),
            node("pack", &[], &[(2, 0), (3, 0)]),
        ])
    }

    /// A page goes through a node.
    fn page(board: &mut Board, step: usize, output: Option<usize>) {
        board.started(step);
        board.stopped(step, Duration::from_millis(500));
        if let Some(output) = output {
            board.passed(step, output);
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
        board.due(0, 4);
        (0..4).for_each(|_| board.passed(0, 0));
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
        board.started(3);
        assert_eq!(shown(&board, (24, 80))[3], lines[3]);
        board.stopped(3, Duration::ZERO);
        board.due(3, 3);
        page(&mut board, 3, Some(0));
        let lines = shown(&board, (24, 80));
        assert!(lines[3].contains(" 33%  1/3 · "), "{lines:#?}");
        assert_eq!(lines[4], "  · pack   ");

        (0..2).for_each(|_| page(&mut board, 3, Some(0)));
        (0..4).for_each(|_| page(&mut board, 4, Some(0)));
        (0..3).for_each(|_| board.packed(4));
        let lines = shown(&board, (24, 80));
        assert!(lines[4].ends_with(" 75%  3/4 packed"), "{lines:#?}");
        // Only those that are not done, as the list has to fit.
        let few = shown(&board, (5, 80));
        assert_eq!(few, [&lines[4][..], "  4 of 5 nodes are done"]);
        board.packed(4);
        assert!(board.goals().iter().all(|goal| goal.reached));
    }

    #[test]
    fn the_time_stands_still_without_a_page() {
        let mut board = board();
        let later = Instant::now() + Duration::from_secs(60);
        board.started(2);
        board.started(2);
        board.stopped(2, Duration::ZERO);
        assert!(board.0[2].time(later) > Duration::from_secs(50));
        let line = |board: &Board| board.live(Duration::ZERO, (24, 80));
        assert!(!line(&board).contains(&WAITING.on_default().to_string()));
        board.stopped(2, Duration::ZERO);
        assert!(board.0[2].time(later) < Duration::from_secs(10));
        assert!(line(&board).contains(&WAITING.on_default().to_string()));
    }

    #[test]
    fn a_stopped_run_shows_what_was_not_done() {
        let mut board = board();
        assert!(board.unfinished(80).is_none());
        board.due(0, 3);
        (0..3).for_each(|_| board.passed(0, 0));
        page(&mut board, 1, Some(0));
        (0..2).for_each(|_| page(&mut board, 1, Some(1)));
        page(&mut board, 2, Some(0));
        (0..2).for_each(|_| page(&mut board, 3, None));
        board.due(3, 2);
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
            board.next_volume();
            board.due(0, 3);
            (0..3).for_each(|_| board.passed(0, 0));
            (0..3).for_each(|_| page(&mut board, 1, Some(1)));
            board.due(3, 3);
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
                "  ✓ detect   0 color · 6 gray{:>41}{:>10}",
                "2.0 img/s", "3.0s"
            )
        );
        assert!(text.contains("  – jpeg     0 pages"), "{text}");
    }
}
