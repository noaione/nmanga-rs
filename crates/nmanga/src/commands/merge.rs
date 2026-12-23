//! `merge`, from `cli/merge_chapters.py`.

use std::path::{Path, PathBuf};

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::chapters::{ChapterObserver, merge_archives};

use super::plural;
use crate::options::{OutputFileArg, existing_file};
use crate::{UsageError, console};

#[derive(Debug, Args)]
pub struct Merge {
    /// The archives to merge, in this order, into one CBZ in place of the first or at --output.
    /// The originals are then deleted, and only their images are kept: other files and comments
    /// are lost
    #[arg(value_name = "ARCHIVE_FILES", required = true, value_parser = existing_file())]
    archives: Vec<PathBuf>,
    #[command(flatten)]
    output: OutputFileArg,
}

struct Reading;

impl ChapterObserver for Reading {
    fn archive_started(&mut self, path: &Path) {
        console::info(&format!("Merging {}", console::file_name(path)));
    }
}

impl Merge {
    pub fn run(self) -> color_eyre::Result<()> {
        ensure!(
            self.archives.len() > 1,
            UsageError("give at least two archives to merge".into())
        );
        let report = merge_archives(&self.archives, self.output.output.as_deref(), &mut Reading)
            .wrap_err("cannot merge the archives")?;

        console::done(&format!(
            "Merged {} into {}, {}",
            plural(self.archives.len(), "archive"),
            report.output.display(),
            plural(report.pages, "page")
        ));
        if report.renamed {
            console::warn(
                "the page names clash or would sort in another order, so every page has the number of its archive in front",
            );
        }
        if let Some((_, first)) = report.not_deleted.first() {
            let names = report.not_deleted.iter();
            console::warn(&format!(
                "could not delete {}: {}\nThe first one: {first}",
                plural(report.not_deleted.len(), "merged archive"),
                console::few(names.map(|(path, _)| console::file_name(path)))
            ));
        }
        Ok(())
    }
}
