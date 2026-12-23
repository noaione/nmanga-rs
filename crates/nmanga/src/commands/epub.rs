//! `epub`, from `cli/epub_stuff.py`: taking EPUBs apart and comparing them.

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr, ensure};
use nmanga_ebook::epub::EpubError;
use nmanga_ebook::epub::extract::extract;
use nmanga_ebook::epub::merge::{MergeError, merge_images};

use super::plural;
use crate::UsageError;
use crate::console::{self, Progress};
use crate::options::{ForceArg, RequiredOutputFolderArg, existing_file, existing_folder};

#[derive(Debug, Subcommand)]
pub enum Epub {
    /// Extract all referenced images from an EPUB file
    Extract(Extract),
    /// Merge replacement images into an extracted EPUB
    MergeImages(MergeImages),
}

#[derive(Debug, Args)]
pub struct Extract {
    #[arg(value_name = "ARCHIVE_FILE", value_parser = existing_file())]
    epub: PathBuf,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct MergeImages {
    #[arg(value_name = "EXTRACTED_FOLDER", value_parser = existing_folder())]
    extracted: PathBuf,
    #[arg(value_name = "IMAGE_FOLDER", value_parser = existing_folder())]
    images: PathBuf,
    /// Delete the old image files after references are updated
    #[arg(long)]
    remove_originals: bool,
}

impl Epub {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Extract(command) => command.run(),
            Self::MergeImages(command) => command.run(),
        }
    }
}

fn check_extension(path: &Path) -> Result<(), UsageError> {
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("epub"))
    {
        return Ok(());
    }
    Err(UsageError(format!(
        "{} is not an EPUB file (expected .epub extension)",
        path.display()
    )))
}

/// A progress line that starts once the total is known.
fn step(label: &str, bar: &mut Option<Progress>, total: usize) -> ControlFlow<()> {
    bar.get_or_insert_with(|| console::progress(label, Some(total as u64)))
        .inc();
    ControlFlow::Continue(())
}

impl Extract {
    fn run(self) -> color_eyre::Result<()> {
        check_extension(&self.epub)?;
        let output = &self.output.output;
        let mut bar = None;
        let found = extract(&self.epub, output, self.force.force, |_, total| {
            step("Extracting", &mut bar, total)
        })
        .wrap_err_with(|| format!("cannot extract {}", self.epub.display()))?;
        drop(bar);

        if found.written > 0 || found.skipped == 0 {
            console::done(&format!(
                "Extracted {} to {}",
                plural(found.written, "image"),
                output.display()
            ));
        }
        if found.skipped > 0 {
            console::skipped(&format!(
                "Skipped {} that exist already, `-f` replaces them",
                plural(found.skipped, "image")
            ));
        }
        if !found.text_pages.is_empty() {
            console::warn(&format!(
                "left out {} with text and no image: {}",
                plural(found.text_pages.len(), "page"),
                console::few(found.text_pages.into_iter())
            ));
        }
        if found.unsized_pages > 0 {
            console::warn(&format!(
                "left out {}, no image gives a size for them",
                plural(found.unsized_pages, "blank page")
            ));
        }
        if !found.missing.is_empty() {
            console::warn(&format!(
                "could not read {} that the EPUB names: {}",
                plural(found.missing.len(), "file"),
                console::few(found.missing.iter().cloned())
            ));
        }
        ensure!(
            found.missing.is_empty(),
            "could not extract everything from {}",
            self.epub.display()
        );
        Ok(())
    }
}

impl MergeImages {
    fn run(self) -> color_eyre::Result<()> {
        let merged = merge_images(&self.extracted, &self.images, self.remove_originals);
        let replaced = match merged {
            Err(EpubError::Merge(MergeError::Partly {
                path,
                error,
                changed,
            })) => {
                let changed = if changed.is_empty() {
                    "Nothing was changed.".into()
                } else {
                    format!(
                        "Changed already: {}. The original images are still there, \
                         unless one differs only in case.",
                        console::few(changed.into_iter())
                    )
                };
                return Err(error)
                    .wrap_err_with(|| format!("cannot change {}\n{changed}", path.display()));
            }
            merged => merged.map_err(|error| {
                let text = format!("{error}\nNothing was changed.");
                Report::new(error).wrap_err(text)
            })?,
        };
        for found in &replaced {
            console::debug(&format!("Replaced {} with {}", found.old, found.new));
        }
        console::done(&format!(
            "Merged {} into {}",
            plural(replaced.len(), "replacement image"),
            self.extracted.display()
        ));
        Ok(())
    }
}
