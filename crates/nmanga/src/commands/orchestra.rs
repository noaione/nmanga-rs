//! `orchestra`, the workflows of `nmanga-orchestra`.

use std::env;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use anstyle::{AnsiColor, Style};
use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr};
use nmanga_core::cancel::CancelToken;
use nmanga_core::number::Volume;
use nmanga_core::times::current_year;
use nmanga_orchestra::{Observer, Options, RunError, Setup, Workflow, volumes_done};

use super::{plural, timed, warn_if_first_time};
use crate::console::{self, Cell, Live};
use crate::help::terminal_width;
use crate::options::{ForceArg, RecursiveArg, ShortThreadsArg, existing_file};
use crate::settings::defaults;

mod board;
use board::Board;

const WORKFLOW_NAME: Style = Style::new()
    .bold()
    .fg_color(Some(anstyle::Color::Ansi(AnsiColor::Blue)));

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
    #[arg(long, value_name = "FILE", value_parser = existing_file(), conflicts_with = "recursive")]
    book: Option<PathBuf>,
    #[command(flatten)]
    recursive: RecursiveArg,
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
            recursive: self.recursive.recursive,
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
        let volumes = match (workflow.volumes(), workflow.folders()) {
            (0, 0) => String::new(),
            (0, count) => format!(" for {}", plural(count, "folder")),
            (count, _) => format!(" for {}", plural(count, "volume")),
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

/// Shows what a run reports.
struct Reporter {
    cancel: CancelToken,
    board: Arc<Mutex<Board>>,
    live: Mutex<Option<Live>>,
}

impl Reporter {
    fn new(workflow: &Workflow) -> color_eyre::Result<Self> {
        let reporter = Self {
            cancel: console::watch_ctrl_c()?,
            board: Arc::new(Mutex::new(Board::new(workflow))),
            live: Mutex::default(),
        };
        reporter.show();
        Ok(reporter)
    }

    fn board(&self) -> MutexGuard<'_, Board> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn show(&self) {
        let board = self.board.clone();
        let live = console::live(move |time, size| {
            let board = board.lock().unwrap_or_else(PoisonError::into_inner);
            board.live(time, size)
        });
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = Some(live);
    }

    /// Before something else is shown at the bottom.
    fn clear(&self) {
        *self.live.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

impl Observer for Reporter {
    fn volume_started(&self, volume: &str, at: usize, of: usize) {
        self.board().progress.next_volume();
        console::info(&format!("Starting {volume} ({at} of {of})"));
    }

    fn confirm(&self, _node: &str, text: &str) -> Result<bool, String> {
        self.clear();
        let answer = console::confirm(text, false).or_else(|error| {
            if error.downcast_ref::<console::Interrupted>().is_none() {
                return Err(error.to_string());
            }
            self.cancel.cancel();
            Ok(false)
        });
        if answer == Ok(true) {
            self.show();
        }
        answer
    }

    #[cfg(feature = "epub-render")]
    fn find_browser(&self) -> Result<Option<PathBuf>, String> {
        // It may ask whether to download one.
        self.clear();
        let found = super::browser::find_or_download(&self.cancel);
        self.show();
        found.map_err(|error| format!("{error:#}"))
    }

    fn note(&self, node: &str, text: &str) {
        console::info(&format!("`{node}`: {text}"));
    }

    fn warning(&self, text: &str) {
        console::warn(text);
    }

    fn pages_due(&self, step: usize, pages: usize) {
        self.board().progress.due(step, pages);
    }

    fn node_started(&self, step: usize) {
        self.board().progress.started(step);
    }

    fn node_stopped(&self, step: usize, took: Duration) {
        self.board().progress.stopped(step, took);
    }

    fn pixels_done(&self, step: usize, pixels: u64, gpu: Option<Duration>) {
        self.board().progress.pixels(step, pixels, gpu);
    }

    fn page_passed(&self, step: usize, output: usize) {
        self.board().progress.passed(step, output);
    }

    fn page_packed(&self, step: usize) {
        self.board().progress.packed(step);
    }
}

impl Run {
    fn run(self) -> color_eyre::Result<()> {
        let workflow = self.workflow.load(&self.volume)?;
        let wf_name = console::sanitize(&self.workflow.name(&workflow));
        console::styled_info(&format!(
            "Running {WORKFLOW_NAME}{wf_name}{WORKFLOW_NAME:#}, {} at once",
            plural(self.threads.threads as usize, "page")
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
            Err(error) => {
                if let Some(lines) = reporter.board().unfinished(terminal_width()) {
                    console::result(&lines);
                }
                return Err(failed(error));
            }
        };

        let board = std::mem::replace(&mut *reporter.board(), Board::new(&workflow));
        console::info("Breakdown:");
        console::result(&board.result(terminal_width()));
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
                _ => "Cancelled, nothing".to_owned(),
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
