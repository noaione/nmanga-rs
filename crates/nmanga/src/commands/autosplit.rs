//! `autosplit`, from `cli/auto_split.py`.

use std::path::Path;

use clap::Args;
use color_eyre::Report;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::archive::is_archive;
use nmanga_core::chapters::{
    ChapterError, ChapterObserver, SplitOptions, SplitReport, Stop, check_split_by_names,
    find_volumes, split_by_names,
};

use super::plural;
use crate::options::PathOrArchiveArg;
use crate::{UsageError, console};

#[derive(Debug, Args)]
pub struct Autosplit {
    #[command(flatten)]
    path: PathOrArchiveArg,
    /// The title of the series (used on volume filename, and inner filename)
    #[arg(short, long, value_name = "TEXT", allow_hyphen_values = true)]
    title: String,
    /// The publisher of the series (used on inner filename)
    #[arg(long, alias = "pub", value_name = "TEXT", allow_hyphen_values = true)]
    publisher: Option<String>,
    /// The title of the series (used on inner filename, will override --title)
    #[arg(long, alias = "it", value_name = "TEXT", allow_hyphen_values = true)]
    inner_title: Option<String>,
    /// Limit the volume regex to certain ripper only
    #[arg(long, alias = "lt", value_name = "TEXT", allow_hyphen_values = true)]
    limit_to: Option<String>,
    /// Mark the series as oneshot
    #[arg(long, alias = "oshot")]
    is_oneshot: bool,
}

/// Says each chapter as it is written. The rest is in the report.
pub(super) struct Created;

impl ChapterObserver for Created {
    fn chapter_finished(&mut self, _chapter: &str, path: &Path) {
        console::done(&format!("Created {}", console::file_name(path)));
    }
}

/// What to end with if Ctrl+C is why a split did not finish. `earlier` chapters of other volumes are
/// written.
pub(super) fn split_stopped(error: &ChapterError, earlier: usize) -> Option<Report> {
    let ChapterError::Stopped {
        cause: Stop::Cancelled(_),
        written,
    } = error
    else {
        return None;
    };
    Some(console::stopped(&match earlier + written.len() {
        0 => "no chapter was written".to_owned(),
        count => format!("{} written before are kept", plural(count, "chapter")),
    }))
}

/// What a split did, once it has worked.
pub(super) fn summarize(report: &SplitReport, source: &Path, output: &Path) {
    if report.pages_total == 0 {
        console::warn(&format!("no images in {}", source.display()));
    }
    if !report.created.is_empty() {
        console::done(&format!(
            "Created {} in {}",
            plural(report.created.len(), "chapter archive"),
            output.display()
        ));
    }
    if !report.numbered.is_empty() {
        console::warn(&format!(
            "the page names would sort in another order without their folders, so every page has a number in front in {}",
            console::few(report.numbered.iter().cloned())
        ));
    }
    if !report.skipped.is_empty() {
        console::warn(&format!(
            "skipped {} that already exist: {}",
            plural(report.skipped.len(), "chapter"),
            console::few(report.skipped.iter().cloned())
        ));
    }
}

impl Autosplit {
    pub fn run(self) -> color_eyre::Result<()> {
        let path = &self.path.path;
        ensure!(
            path.is_dir() || is_archive(path),
            UsageError(format!("{} is not a folder or an archive", path.display()))
        );
        let title = self.inner_title.as_deref().unwrap_or(&self.title);
        let publisher = self.publisher.as_deref();
        let volumes = find_volumes(path, &self.title, self.limit_to.as_deref(), self.is_oneshot)
            .wrap_err_with(|| format!("cannot split {}", path.display()))?;

        // Every volume is read before the first chapter is written.
        for volume in &volumes {
            let source = &volume.path;
            check_split_by_names(source, &volume.output_dir, title, publisher)
                .wrap_err_with(|| format!("cannot split {}", source.display()))?;
        }

        let options = SplitOptions {
            overwrite: false,
            cancel: console::watch_ctrl_c()?,
        };
        let mut written = 0;
        for volume in &volumes {
            let source = &volume.path;
            let number = console::file_name(&volume.output_dir);
            if self.is_oneshot && path.is_dir() {
                console::info(&format!(
                    "Marking as oneshot ({number}): {}",
                    source.display()
                ));
            } else if !volume.matched {
                console::warn(&format!(
                    "cannot read the volume from the name of {}, using {number}",
                    source.display()
                ));
            }
            console::info(&format!("Processing {}", source.display()));
            let report = split_by_names(
                source,
                &volume.output_dir,
                title,
                publisher,
                &options,
                &mut Created,
            );
            if let Some(stopped) = report
                .as_ref()
                .err()
                .and_then(|e| split_stopped(e, written))
            {
                return Err(stopped);
            }
            let report = report.wrap_err_with(|| match written {
                0 => format!("cannot split {}", source.display()),
                _ => format!(
                    "cannot split {}, {} of earlier volumes are written and kept",
                    source.display(),
                    plural(written, "chapter")
                ),
            })?;
            written += report.created.len();
            summarize(&report, source, &volume.output_dir);
        }
        Ok(())
    }
}
