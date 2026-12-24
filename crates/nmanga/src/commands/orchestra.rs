//! `orchestra`, the workflows of `nmanga-orchestra`.

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ::console::measure_text_width;
use anstyle::{AnsiColor, Style};
use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr};
use nmanga_core::cancel::CancelToken;
use nmanga_core::number::Volume;
use nmanga_orchestra::{Observer, Options, RunError, Setup, Workflow, volumes_done};

use super::pack::current_year;
use super::{elapsed, plural, timed, warn_if_first_time};
use crate::console::{self, Cell, Footer, Progress};
use crate::options::{ForceArg, ShortThreadsArg, existing_file};
use crate::settings::defaults;

#[derive(Debug, Subcommand)]
pub enum Orchestra {
    /// Run a workflow of nodes over the pages
    Run(Run),
    /// Check a workflow and show what it does, without running it
    Validate(WorkflowArgs),
}

#[derive(Debug, Args)]
pub struct WorkflowArgs {
    #[arg(value_name = "FILE", value_parser = existing_file())]
    file: PathBuf,
    /// The value of an input of the workflow, can be repeated
    #[arg(long, value_name = "NAME=VALUE", value_parser = setting)]
    set: Vec<(String, String)>,
    /// A book file, to run the workflow for each of its volumes
    #[arg(long, value_name = "FILE", value_parser = existing_file())]
    book: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct Run {
    #[command(flatten)]
    workflow: WorkflowArgs,
    /// Only run this volume of the book, such as `2` or `2-3`, can be repeated
    #[arg(long, alias = "vol", value_name = "VOLUME", requires = "book")]
    volume: Vec<Volume>,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

fn setting(text: &str) -> Result<(String, String), &'static str> {
    text.split_once('=')
        .filter(|(name, _)| !name.is_empty())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .ok_or("not `NAME=VALUE`")
}

impl Orchestra {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Run(command) => timed(|| command.run()),
            Self::Validate(command) => command.validate(),
        }
    }
}

impl WorkflowArgs {
    fn load(&self, volumes: &[Volume]) -> color_eyre::Result<Workflow> {
        let current = env::current_dir().wrap_err("cannot tell which folder this is")?;
        if self.book.is_some() {
            warn_if_first_time();
        }
        let setup = Setup {
            book: self.book.as_deref(),
            volumes,
            defaults: defaults().clone(),
            year: current_year(),
        };
        let workflow = nmanga_orchestra::load(&self.file, &self.set, &current, &setup)?;
        for warning in &workflow.warnings {
            console::warn(warning);
        }
        Ok(workflow)
    }

    /// The name of the workflow, or of its file.
    fn name(&self, workflow: &Workflow) -> String {
        let name = workflow.name.clone();
        name.unwrap_or_else(|| console::file_name(&self.file))
    }

    fn validate(self) -> color_eyre::Result<()> {
        let workflow = self.load(&[])?;
        let rows: Vec<Vec<Cell>> = workflow
            .steps
            .iter()
            .map(|step| {
                let from: Vec<String> = step
                    .from
                    .iter()
                    .map(|&link| workflow.link_name(link))
                    .collect();
                let gives = match (step.gives, step.kind.outputs) {
                    (None, _) => String::new(),
                    (Some(kind), []) => kind.name().to_owned(),
                    (Some(kind), outputs) => format!("{}: {}", kind.name(), outputs.join(", ")),
                };
                vec![
                    step.name.as_str().into(),
                    step.kind.name.into(),
                    from.join(", ").into(),
                    gives.into(),
                ]
            })
            .collect();
        let volumes = match workflow.volumes() {
            0 => String::new(),
            count => format!(" for {}", plural(count, "volume")),
        };
        let title = format!(
            "{} is fine{volumes}, {} in the order they run:",
            self.name(&workflow),
            plural(rows.len(), "node")
        );
        console::table(&title, &["node", "type", "from", "gives"], &rows);
        Ok(())
    }
}

/// The time that the pages in a node have spent there, together.
struct Busy {
    /// On how many pages it works now.
    pages: u32,
    /// Until `since`.
    time: Duration,
    since: Instant,
}

/// What a node has done so far, in all volumes of a book.
struct NodeState {
    name: String,
    kind: &'static str,
    outputs: &'static [&'static str],
    busy: Mutex<Busy>,
    /// The pages that left each output.
    pages: Vec<AtomicUsize>,
    /// In nanoseconds, as some nodes take less than a microsecond for a page.
    took: AtomicU64,
}

const NODE_COLUMNS: [&str; 4] = ["node", "type", "pages", "time"];

impl NodeState {
    /// On how many pages it works now, and the time that all of them have taken so far. `change` is for
    /// pages that come or go.
    fn busy(&self, change: i32) -> (u32, Duration) {
        let mut busy = self.busy.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let more = now.duration_since(busy.since) * busy.pages;
        busy.time += more;
        busy.since = now;
        busy.pages = busy.pages.saturating_add_signed(change);
        (busy.pages, busy.time)
    }

    fn pages(&self) -> String {
        let pages = self.pages.iter().map(|pages| pages.load(Relaxed));
        if self.outputs.is_empty() {
            return pages.sum::<usize>().to_string();
        }
        let each: Vec<String> = pages
            .zip(self.outputs)
            .map(|(pages, output)| format!("{pages} {output}"))
            .collect();
        each.join(", ")
    }

    fn row(&self, mark: &str, style: Style) -> Vec<Cell> {
        let took = elapsed(Duration::from_nanos(self.took.load(Relaxed)));
        let name = format!("{mark}{}", self.name);
        [name, self.kind.to_owned(), self.pages(), took]
            .map(|text| Cell::new(style, text))
            .into()
    }
}

/// The label of a round in which no node has worked yet.
const UNNAMED: &str = "Processing";

/// The node that took the most time since `before`, which names a round of pages through many nodes.
fn slowest(nodes: &[NodeState], before: &[Duration]) -> String {
    nodes
        .iter()
        .zip(before)
        .map(|(node, before)| (node.busy(0).1.saturating_sub(*before), &node.name))
        .filter(|(time, _)| !time.is_zero())
        .max_by_key(|(time, _)| *time)
        .map_or_else(|| UNNAMED.to_owned(), |(_, name)| name.clone())
}

/// The nodes while they run. Those that work now stand out, and those that did nothing yet are gray.
fn live(nodes: &[NodeState], time: Duration, height: usize) -> String {
    // The header, and the progress lines above.
    let fits = nodes.len() + 5 <= height;
    let rows: Vec<Vec<Cell>> = nodes
        .iter()
        .filter_map(|node| {
            let passed = || node.pages.iter().any(|pages| pages.load(Relaxed) > 0);
            let started = node.took.load(Relaxed) > 0 || passed();
            if node.busy(0).0 > 0 {
                let mark = format!("{} ", console::spinner(time));
                Some(node.row(&mark, AnsiColor::Green.on_default().bold()))
            } else if !fits {
                None
            } else if started {
                Some(node.row("  ", Style::new()))
            } else {
                Some(node.row("  ", AnsiColor::BrightBlack.on_default()))
            }
        })
        .collect();
    let [node, rest @ ..] = NODE_COLUMNS;
    let node = format!("  {node}");
    let headers: Vec<&str> = std::iter::once(node.as_str()).chain(rest).collect();
    crate::table::draw(&headers, &rows, None)
}

/// Shows what a run reports.
struct Reporter {
    cancel: CancelToken,
    progress: Mutex<Option<Progress>>,
    nodes: Arc<[NodeState]>,
    footer: Mutex<Option<Footer>>,
}

impl Reporter {
    fn new(workflow: &Workflow) -> color_eyre::Result<Self> {
        let nodes = workflow.steps.iter().map(|step| NodeState {
            name: step.name.clone(),
            kind: step.kind.name,
            outputs: step.kind.outputs,
            busy: Mutex::new(Busy {
                pages: 0,
                time: Duration::ZERO,
                since: Instant::now(),
            }),
            pages: (0..step.kind.outputs.len().max(1))
                .map(|_| AtomicUsize::new(0))
                .collect(),
            took: AtomicU64::new(0),
        });
        let reporter = Self {
            cancel: console::watch_ctrl_c()?,
            progress: Mutex::default(),
            nodes: nodes.collect(),
            footer: Mutex::default(),
        };
        reporter.show_nodes();
        Ok(reporter)
    }

    fn show_nodes(&self) {
        let nodes = self.nodes.clone();
        let footer = console::footer(move |time, height| live(&nodes, time, height));
        *self.footer.lock().unwrap_or_else(PoisonError::into_inner) = Some(footer);
    }

    /// Ends the lines at the bottom, before something else is shown there.
    fn clear(&self) {
        *self.footer.lock().unwrap_or_else(PoisonError::into_inner) = None;
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Observer for Reporter {
    fn round_started(&self, label: Option<&str>, pages: usize) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        let total = Some(pages as u64);
        *progress = Some(match label {
            Some(label) => console::progress(label, total),
            None => {
                let nodes = self.nodes.clone();
                let before: Vec<Duration> = nodes.iter().map(|node| node.busy(0).1).collect();
                let names = nodes.iter().map(|node| node.name.clone());
                let widest = names
                    .chain([UNNAMED.to_owned()])
                    .max_by_key(|name| measure_text_width(name))
                    .unwrap_or_default();
                console::start_named(&widest, total, move || slowest(&nodes, &before))
            }
        });
    }

    fn volume_started(&self, volume: &str, at: usize, of: usize) {
        // The progress lines of the volume before stay above this.
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = None;
        console::info(&format!("Starting {volume} ({at} of {of})"));
    }

    fn confirm(&self, _node: &str, text: &str) -> Result<bool, String> {
        // The question comes after the progress line, not over it.
        self.clear();
        let answer = console::confirm(text, false).or_else(|error| {
            if error.downcast_ref::<console::Interrupted>().is_none() {
                return Err(error.to_string());
            }
            self.cancel.cancel();
            Ok(false)
        });
        if answer == Ok(true) {
            self.show_nodes();
        }
        answer
    }

    fn page_done(&self) {
        let progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(progress) = progress.as_ref() {
            progress.inc();
        }
    }

    fn note(&self, node: &str, text: &str) {
        console::info(&format!("`{node}`: {text}"));
    }

    fn warning(&self, text: &str) {
        console::warn(text);
    }

    fn node_started(&self, step: usize) {
        self.nodes[step].busy(1);
    }

    fn node_stopped(&self, step: usize, took: Duration) {
        let node = &self.nodes[step];
        node.busy(-1);
        node.took.fetch_add(took.as_nanos() as u64, Relaxed);
    }

    fn page_passed(&self, step: usize, output: usize) {
        self.nodes[step].pages[output].fetch_add(1, Relaxed);
    }
}

impl Run {
    fn run(self) -> color_eyre::Result<()> {
        let workflow = self.workflow.load(&self.volume)?;
        let names: Vec<&str> = workflow
            .steps
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        console::info(&format!(
            "Running {}: {}",
            self.workflow.name(&workflow),
            names.join(", ")
        ));
        let reporter = Reporter::new(&workflow)?;
        let options = Options {
            threads: self.threads.threads,
            force: self.force.force,
            cancel: reporter.cancel.clone(),
            #[cfg(feature = "pgrt")]
            cache_dir: super::pgrt::infer::default_cache(),
            #[cfg(not(feature = "pgrt"))]
            cache_dir: None,
        };
        let result = nmanga_orchestra::run(&workflow, &options, &reporter);
        reporter.clear();
        let saved = match result {
            Ok(saved) => saved,
            Err(error) => return Err(failed(error)),
        };

        let rows: Vec<Vec<Cell>> = reporter
            .nodes
            .iter()
            .map(|node| node.row("", Style::new()))
            .collect();
        console::table("Breakdown:", &NODE_COLUMNS, &rows);
        for target in saved {
            let path = target.path.display();
            match target.pages {
                0 => console::skipped(&format!("Nothing to save to {path}")),
                pages => console::done(&format!("Saved {} to {path}", plural(pages, "page"))),
            }
        }
        Ok(())
    }
}

/// What to tell of a run that did not finish.
fn failed(error: RunError) -> Report {
    // What is in the way of one volume, and what became of the others.
    let (inner, others) = match &error {
        RunError::Volume {
            volume,
            saved,
            left,
            error,
        } => (&**error, Some((volume, volumes_done(saved, left)))),
        other => (other, None),
    };
    match inner {
        // Like Ctrl+C, and `confirm` says why.
        RunError::Cancelled(_) | RunError::Stopped { .. } => {
            let start = match inner {
                RunError::Stopped { .. } => format!("{inner}. Nothing"),
                _ => "Stopped, nothing".to_owned(),
            };
            console::skipped(&match others {
                Some((volume, done)) => format!("{start} of {volume} was saved. {done}"),
                None => format!("{start} was saved"),
            });
            console::Interrupted.into()
        }
        // Says itself what was and was not saved.
        RunError::Stuck { .. } => error.into(),
        _ => {
            // With volumes the message says which are saved.
            let text = match others {
                Some(_) => error.to_string(),
                None => format!("{error}\nNothing was saved."),
            };
            Report::new(error).wrap_err(text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nodes_that_work_stand_out() {
        let node = |name: &str, outputs, working, pages: &[usize], took| NodeState {
            name: name.into(),
            kind: "kind",
            outputs,
            busy: Mutex::new(Busy {
                pages: working,
                time: Duration::from_nanos(took),
                since: Instant::now(),
            }),
            pages: pages.iter().map(|&pages| AtomicUsize::new(pages)).collect(),
            took: AtomicU64::new(took),
        };
        let nodes = [
            node("load", &[], 0, &[9], 0),
            node("detect", &["color", "gray"], 2, &[1, 3], 1_250_000_000),
            node("save", &[], 0, &[0], 0),
        ];
        let text = live(&nodes, Duration::ZERO, 24);
        assert_eq!(
            anstream::adapter::strip_str(&text).to_string(),
            "  node    type  pages            time\n  \
               load    kind  9                0s\n\
             ⠋ detect  kind  1 color, 3 gray  1.2s\n  \
               save    kind  0                0s"
        );
        let styles: Vec<&str> = text.lines().skip(1).map(|line| &line[..5]).collect();
        assert_eq!(styles, ["\x1b[36m", "\x1b[1m\x1b", "\x1b[90m"]);
        // Only those that work, as the list has to fit.
        assert_eq!(live(&nodes, Duration::ZERO, 7).lines().count(), 2);

        // What was before the round does not count, and a page that is still in a node does.
        let second = Duration::from_secs(1);
        assert_eq!(slowest(&nodes[2..], &[Duration::ZERO]), "Processing");
        assert_eq!(slowest(&nodes, &[Duration::ZERO; 3]), "detect");
        nodes[0].busy.lock().unwrap().time = second;
        assert_eq!(slowest(&nodes, &[Duration::ZERO, second, second]), "load");
        nodes[2].busy.lock().unwrap().pages = 1;
        nodes[2].busy.lock().unwrap().since -= 2 * second;
        assert_eq!(slowest(&nodes, &[Duration::ZERO, second, second]), "save");
    }
}
