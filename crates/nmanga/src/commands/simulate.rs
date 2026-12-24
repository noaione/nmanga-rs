//! `simulate-progress`, from `cli/debugging.py`. Hidden, to look at the progress lines.

use std::thread::sleep;
use std::time::Duration;

use clap::Args;

use crate::options::ThreadsArg;
use crate::{console, jobs};

#[derive(Debug, Args)]
pub struct SimulateProgress {
    /// Do not run any threaded progress bar
    #[arg(long)]
    no_thread: bool,
    #[command(flatten)]
    threads: ThreadsArg,
}

fn wait(milliseconds: u64) {
    sleep(Duration::from_millis(milliseconds));
}

impl SimulateProgress {
    pub fn run(self) -> color_eyre::Result<()> {
        // Kept until the end, so that all lines stay together.
        let first = console::progress("Simulating work", Some(10));
        for _ in 0..10 {
            wait(100);
            first.inc();
        }
        console::done("Simulated 10 steps");

        if !self.no_thread {
            let threads = self.threads.threads;
            console::info("Starting jobs that print messages");
            let tasks: Vec<u64> = (0..10).collect();
            jobs::run("Threaded work", &tasks, threads, |task| {
                // Uneven, so that they do not finish in order.
                wait(100 + task * 7 % 5 * 100);
                console::info(&format!("Started Task-{task}"));
                console::debug(&format!(
                    "Task-{task} is on {:?}",
                    std::thread::current().id()
                ));
                wait(500 + task * 200);
                if task % 4 == 3 {
                    console::warn(&format!("Task-{task} had something to say"));
                }
            })?;
            console::done("Finished 10 jobs");

            console::info("Starting jobs that each have a progress line");
            let tasks: Vec<u64> = (0..5).collect();
            jobs::run("All jobs", &tasks, threads, |task| {
                let progress = console::progress(&format!("New-Task-{task}"), Some(50));
                for _ in 0..50 {
                    wait(40 + task * 20);
                    progress.inc();
                }
                drop(progress);
                console::done(&format!("Finished New-Task-{task}"));
            })?;
        }

        console::info("Starting work of unknown length");
        let progress = console::progress("Long-running", None);
        for _ in 0..50 {
            wait(100);
            progress.inc();
        }
        drop(progress);
        drop(first);
        console::done("Simulated all kinds of progress");
        Ok(())
    }
}
