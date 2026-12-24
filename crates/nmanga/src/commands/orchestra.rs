//! `orchestra`, the workflows of `nmanga-orchestra`.

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr};
use nmanga_core::number::Volume;
use nmanga_orchestra::{Observer, Options, RunError, Setup, Workflow, volumes_done};

use super::pack::current_year;
use super::{plural, timed, warn_if_first_time};
use crate::console::{self, Cell, Progress};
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

/// Shows what a run reports.
#[derive(Default)]
struct Reporter {
    cancelled: Arc<AtomicBool>,
    progress: Mutex<Option<Progress>>,
    /// The pages of each step, by output.
    pages: Mutex<Vec<(usize, Vec<usize>)>>,
}

impl Observer for Reporter {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn round_started(&self, label: &str, pages: usize) {
        let mut progress = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        *progress = Some(console::progress(label, Some(pages as u64)));
    }

    fn volume_started(&self, volume: &str, at: usize, of: usize) {
        // The progress lines of the volume before stay above this.
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = None;
        console::info(&format!("Starting {volume} ({at} of {of})"));
    }

    fn confirm(&self, _node: &str, text: &str) -> Result<bool, String> {
        // The question comes after the progress line, not over it.
        *self.progress.lock().unwrap_or_else(PoisonError::into_inner) = None;
        console::confirm(text, false).or_else(|error| {
            if error.downcast_ref::<console::Interrupted>().is_none() {
                return Err(error.to_string());
            }
            self.cancelled.store(true, Ordering::Relaxed);
            Ok(false)
        })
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

    fn node_finished(&self, step: usize, pages: &[usize]) {
        let mut all = self.pages.lock().unwrap_or_else(PoisonError::into_inner);
        // The volumes of a book are added up.
        match all.iter_mut().find(|(known, _)| *known == step) {
            Some((_, sums)) => sums.iter_mut().zip(pages).for_each(|(sum, n)| *sum += n),
            None => all.push((step, pages.to_vec())),
        }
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
        let reporter = Reporter::default();
        let cancelled = reporter.cancelled.clone();
        ctrlc::set_handler(move || cancelled.store(true, Ordering::Relaxed))
            .wrap_err("cannot watch for Ctrl+C")?;
        let options = Options {
            threads: self.threads.threads,
            force: self.force.force,
            #[cfg(feature = "pgrt")]
            cache_dir: super::pgrt::infer::default_cache(),
            #[cfg(not(feature = "pgrt"))]
            cache_dir: None,
        };
        let result = nmanga_orchestra::run(&workflow, &options, &reporter);
        // The progress line ends before what comes next.
        *reporter
            .progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        let saved = match result {
            Ok(saved) => saved,
            Err(error) => return Err(failed(error)),
        };

        let finished = reporter.pages.into_inner();
        let rows: Vec<Vec<Cell>> = finished
            .unwrap_or_else(PoisonError::into_inner)
            .into_iter()
            .map(|(at, pages)| {
                let step = &workflow.steps[at];
                let pages = match step.kind.outputs {
                    [] => pages.first().map(ToString::to_string).unwrap_or_default(),
                    outputs => {
                        let each: Vec<String> = outputs
                            .iter()
                            .zip(pages)
                            .map(|(output, pages)| format!("{pages} {output}"))
                            .collect();
                        each.join(", ")
                    }
                };
                vec![
                    step.name.as_str().into(),
                    step.kind.name.into(),
                    pages.into(),
                ]
            })
            .collect();
        console::table("Pages of each node:", &["node", "type", "pages"], &rows);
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
        RunError::Cancelled | RunError::Stopped { .. } => {
            let why = match inner {
                RunError::Stopped { .. } => format!("{inner}. "),
                _ => String::new(),
            };
            console::skipped(&match others {
                Some((volume, done)) => {
                    format!("{why}Stopped, nothing of {volume} was saved. {done}")
                }
                None => format!("{why}Stopped, nothing was saved"),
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
