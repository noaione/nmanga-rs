//! `orchestra`, the workflows of `nmanga-orchestra`.

use std::env;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr};
use nmanga_orchestra::{Observer, Options, RunError, Workflow};

use super::{plural, timed};
use crate::console::{self, Cell, Progress};
use crate::options::{ForceArg, ShortThreadsArg, existing_file};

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
}

#[derive(Debug, Args)]
pub struct Run {
    #[command(flatten)]
    workflow: WorkflowArgs,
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
    fn load(&self) -> color_eyre::Result<Workflow> {
        let current = env::current_dir().wrap_err("cannot tell which folder this is")?;
        let workflow = nmanga_orchestra::load(&self.file, &self.set, &current)?;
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
        let workflow = self.load()?;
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
        let title = format!(
            "{} is fine, {} in the order they run:",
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
        all.push((step, pages.to_vec()));
    }
}

impl Run {
    fn run(self) -> color_eyre::Result<()> {
        let workflow = self.workflow.load()?;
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
            Err(RunError::Cancelled) => {
                console::skipped("Stopped, nothing was saved");
                return Err(console::Interrupted.into());
            }
            Err(error @ RunError::Stuck { .. }) => return Err(error.into()),
            Err(error) => {
                let text = format!("{error}\nNothing was saved.");
                return Err(Report::new(error).wrap_err(text));
            }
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
            let folder = target.folder.display();
            match target.pages {
                0 => console::skipped(&format!("Nothing to save to {folder}")),
                pages => console::done(&format!("Saved {} to {folder}", plural(pages, "page"))),
            }
        }
        Ok(())
    }
}
