//! `epub`, from `cli/epub_stuff.py`: taking EPUBs apart and comparing them.

use std::path::{Path, PathBuf};

use anstyle::{AnsiColor, Style};
use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr, ensure};
use nmanga_core::archive::ArchiveError;
use nmanga_ebook::epub::EpubError;
use nmanga_ebook::epub::diff::{BookDiff, Status, diff};
use nmanga_ebook::epub::extract::extract;
use nmanga_ebook::epub::merge::{MergeError, merge_images};

use super::plural;
use crate::UsageError;
use crate::console::{self, Cell, Progress};
use crate::options::{
    ForceArg, RequiredOutputFolderArg, existing_file, existing_folder, existing_path,
};

#[derive(Debug, Subcommand)]
pub enum Epub {
    /// Extract all referenced images from an EPUB file
    Extract(Extract),
    /// Merge replacement images into an extracted EPUB
    MergeImages(MergeImages),
    /// Compare two EPUB files and report differences
    Diff(Diff),
    /// Render all pages from an EPUB file to a folder of images
    Render(super::render::Render),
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
    #[arg(value_name = "IMAGES_PATH", value_parser = existing_path())]
    images: PathBuf,
    /// Delete the old image files after references are updated
    #[arg(long)]
    remove_originals: bool,
}

#[derive(Debug, Args)]
pub struct Diff {
    #[arg(value_name = "OLD_EPUB", value_parser = existing_path())]
    old: PathBuf,
    #[arg(value_name = "NEW_EPUB", value_parser = existing_path())]
    new: PathBuf,
    /// Include volatile OPF metadata (per-build timestamps) in the comparison
    #[arg(long)]
    strict_metadata: bool,
    /// Number of context lines around each change in unified diffs
    #[arg(
        short = 'C',
        long,
        value_name = "INTEGER RANGE 0<=x<=20",
        value_parser = clap::value_parser!(u8).range(0..=20),
        allow_negative_numbers = true,
        default_value_t = 3
    )]
    context: u8,
}

/// The books of `epub diff` differ. It exits with 1 then, like `diff`, without an error message.
#[derive(Debug, thiserror::Error)]
#[error("the books differ")]
pub struct Differences;

impl Epub {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Extract(command) => command.run(),
            Self::MergeImages(command) => command.run(),
            Self::Diff(command) => command.run(),
            Self::Render(command) => command.run(),
        }
    }
}

pub(super) fn check_extension(path: &Path) -> Result<(), UsageError> {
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
pub(super) fn step(label: &str, bar: &mut Option<Progress>, total: usize) {
    bar.get_or_insert_with(|| console::progress(label, Some(total as u64)))
        .inc();
}

impl Extract {
    fn run(self) -> color_eyre::Result<()> {
        check_extension(&self.epub)?;
        let output = &self.output.output;
        let mut bar = None;
        let cancel = console::watch_ctrl_c()?;
        let found = extract(&self.epub, output, self.force.force, &cancel, |_, total| {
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
        // It takes a moment, and must not stop half way.
        console::watch_ctrl_c()?;
        let merged = merge_images(&self.extracted, &self.images, self.remove_originals);
        let replaced = match merged {
            Err(EpubError::Archive(error @ ArchiveError::Unknown { .. })) => {
                return Err(UsageError(error.to_string()).into());
            }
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

fn status(status: Status) -> Cell {
    let (color, word) = match status {
        Status::Identical => (AnsiColor::Green, "identical"),
        Status::Moved => (AnsiColor::Green, "moved"),
        Status::Modified => (AnsiColor::Yellow, "modified"),
        Status::ImageModified => (AnsiColor::Yellow, "image-modified"),
        Status::Reencoded => (AnsiColor::Cyan, "re-encoded"),
        Status::Added => (AnsiColor::Green, "added"),
        Status::Removed => (AnsiColor::Red, "removed"),
        Status::Missing => (AnsiColor::Red, "missing"),
    };
    Cell::new(color.on_default(), word)
}

/// The tables, then the text diffs.
fn show(found: &BookDiff) {
    let (mut identical_pages, mut moved_pages) = (0, 0);
    let mut rows = Vec::new();
    for page in &found.pages {
        match page.status {
            Status::Identical => {
                identical_pages += 1;
                continue;
            }
            Status::Moved => {
                moved_pages += 1;
                continue;
            }
            _ => {}
        }
        rows.push(vec![
            (page.position + 1).to_string().into(),
            status(page.status),
            page.name.as_str().into(),
            page.image.as_deref().unwrap_or("-").into(),
            page.detail.as_str().into(),
        ]);
    }
    if !rows.is_empty() {
        let headers = ["page", "status", "xhtml", "image", "detail"];
        console::table("Pages:", &headers, &rows);
    }

    let size = |size: Option<usize>| size.map_or("-".into(), |size| size.to_string());
    let mut identical_files = 0;
    let mut rows = Vec::new();
    for file in &found.files {
        if file.status == Status::Identical {
            identical_files += 1;
            continue;
        }
        rows.push(vec![
            status(file.status),
            file.name.as_str().into(),
            size(file.old_size).into(),
            size(file.new_size).into(),
            file.detail.as_str().into(),
        ]);
    }
    if !rows.is_empty() {
        let headers = ["status", "file", "old", "new", "detail"];
        console::table("Other files:", &headers, &rows);
    }
    if identical_pages + identical_files > 0 {
        console::info(&format!(
            "{} and {} are identical",
            plural(identical_pages, "page"),
            plural(identical_files, "other file")
        ));
    }
    if moved_pages > 0 {
        console::info(&format!(
            "{} only moved, with other page numbers",
            plural(moved_pages, "page")
        ));
    }

    let pages = found.pages.iter().map(|page| {
        let title = format!("Page {}: {}", page.position + 1, page.name);
        (title, &page.diff)
    });
    let files = found
        .files
        .iter()
        .map(|file| (file.name.clone(), &file.diff));
    for (title, lines) in pages.chain(files).filter(|(_, lines)| !lines.is_empty()) {
        console::result(&block(&title, lines));
    }
}

/// A title and the lines of a unified diff under it, coloured.
fn block(title: &str, lines: &[String]) -> String {
    let title = console::sanitize(title).replace('\n', "\u{fffd}");
    let heading = Style::new().bold().underline();
    let mut text = format!("\n{heading}{title}{heading:#}");
    for (at, line) in lines.iter().enumerate() {
        let color = match line.chars().next() {
            // The first two name the files.
            _ if at < 2 => Some(AnsiColor::Cyan),
            Some('@') => Some(AnsiColor::Cyan),
            Some('+') => Some(AnsiColor::Green),
            Some('-') => Some(AnsiColor::Red),
            _ => None,
        };
        let style = color.map_or(Style::new(), |color| color.on_default());
        let line = console::sanitize(line);
        text.push_str(&format!("\n{style}{line}{style:#}"));
    }
    text
}

impl Diff {
    fn run(self) -> color_eyre::Result<()> {
        if !self.old.is_dir() {
            check_extension(&self.old)?;
        }
        if !self.new.is_dir() {
            check_extension(&self.new)?;
        }
        console::info(&format!(
            "Comparing {} -> {}",
            console::file_name(&self.old),
            console::file_name(&self.new)
        ));
        let cancel = console::watch_ctrl_c()?;
        let mut bar = None;
        let found = diff(
            &self.old,
            &self.new,
            self.strict_metadata,
            usize::from(self.context),
            &cancel,
            |_, total| step("Comparing", &mut bar, total),
        )
        .wrap_err("cannot compare the EPUB files")?;
        drop(bar);

        show(&found);
        match found.changes() {
            0 => {
                console::done("No differences between the two EPUB files");
                Ok(())
            }
            changes => {
                console::info(&format!(
                    "Found {} between the two EPUB files",
                    plural(changes, "change")
                ));
                Err(Differences.into())
            }
        }
    }
}
