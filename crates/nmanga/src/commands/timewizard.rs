//! `timewizard`, from `cli/timewizard.py`.

use std::path::PathBuf;

use clap::Args;
use color_eyre::eyre::{Report, WrapErr, bail, ensure};
use nmanga_core::archive::Source;
use nmanga_core::times::{set_file_times, unix_time};

use super::plural;
use crate::options::PathOrArchiveArg;
use crate::{UsageError, console, report};

#[derive(Debug, Args)]
pub struct Timewizard {
    #[command(flatten)]
    path: PathOrArchiveArg,
    /// The timestamp to set the file to, in seconds since 1970
    #[arg(short, long, value_name = "INTEGER", allow_negative_numbers = true)]
    timestamp: i64,
}

impl Timewizard {
    pub fn run(self) -> color_eyre::Result<()> {
        let timestamp = self.timestamp;
        let time = unix_time(timestamp).ok_or_else(|| {
            UsageError(format!(
                "the timestamp {timestamp} is out of range on this system"
            ))
        })?;
        let path = &self.path.path;
        // Also how an archive is checked to be one.
        let source = Source::open(path)
            .wrap_err_with(|| format!("cannot use {}, nothing was changed", path.display()))?;
        let files: Vec<PathBuf> = if path.is_dir() {
            let images = source.images();
            images
                .iter()
                .filter_map(|image| image.path.clone())
                .collect()
        } else {
            vec![path.clone()]
        };
        ensure!(
            !files.is_empty(),
            "there are no images in {}\nNothing was changed.",
            path.display()
        );

        console::info(&format!(
            "Setting the time of {} to {timestamp}",
            plural(files.len(), "file")
        ));
        let progress = console::progress("Setting times", Some(files.len() as u64));
        let mut failed = 0;
        for file in &files {
            if let Err(error) = set_file_times(file, time) {
                let _ = report::show(&Report::new(error));
                failed += 1;
            }
            progress.inc();
        }
        drop(progress);

        let total = plural(files.len(), "file");
        if failed > 0 {
            bail!(
                "set the time of {} of {total}, {failed} failed",
                files.len() - failed
            );
        }
        console::done(&format!("Set the time of {total}"));
        Ok(())
    }
}
