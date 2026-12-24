//! `manualsplit`, from `cli/manual_split.py`.

use std::path::Path;

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::archive::Source;
use nmanga_core::chapters::{
    PageRules, SplitOptions, collect_source_pages, split_chapters, validate_source_coverage,
};
use nmanga_core::number::{ChapterRange, Volume, format_page_numbers, format_volume_text};

use super::autosplit::{Created, split_stopped, summarize};
use super::{plural, questions};
use crate::console;
use crate::options::{ForceArg, OutputFolderArg, PathOrArchiveArg, VolumeArg};

#[derive(Debug, Args)]
pub struct Manualsplit {
    #[command(flatten)]
    path: PathOrArchiveArg,
    #[command(flatten)]
    volume: VolumeArg,
    /// Ask for a volume for each chapter range (useful for omnibus volumes)
    #[arg(long, alias = "pcv")]
    per_chapter_volume: bool,
    #[command(flatten)]
    output: OutputFolderArg,
    #[command(flatten)]
    force: ForceArg,
}

const MODES: [&str; 4] = [
    "Page number mode (bare `001`, or the standard `p001`/`p001-002` naming)",
    "Regex mode (custom regex with two capture groups for the page number)",
    "Page number mode with custom page number mapping",
    "Regex mode with custom page number mapping",
];

const DEFAULT_REGEX: &str = r"p(?:([\d]{1,4})(?:-)?([\d]{1,4})?).*";

fn page_regex(input: &str) -> Result<(), &'static str> {
    let rules = PageRules::new(Vec::new(), Some(input));
    rules.map(drop).map_err(
        |_| "use a regex with a group around the page number, and a second one for spreads",
    )
}

/// The pages a fragment of a file name stands for. A fragment given again replaces the first.
fn custom_pages(answers: Vec<(u32, String)>) -> Vec<(String, u32)> {
    let mut custom: Vec<(String, u32)> = Vec::new();
    for (page, part) in answers {
        match custom.iter_mut().find(|(other, _)| *other == part) {
            Some(found) => found.1 = page,
            None => custom.push((part, page)),
        }
    }
    custom
}

// The chapter errors say themselves whether anything was written.
fn cannot_split(path: &Path) -> String {
    format!("cannot split {}", path.display())
}

impl Manualsplit {
    pub fn run(self) -> color_eyre::Result<()> {
        let path = &self.path.path;
        let images = Source::open(path)
            .wrap_err_with(|| format!("{}, nothing was written", cannot_split(path)))?
            .images();
        ensure!(
            !images.is_empty(),
            "there are no images in {}\nNothing was written.",
            path.display()
        );
        let volume = self.volume.volume;
        let output = self.output.output.unwrap_or_else(|| {
            let folder = format_volume_text(volume, None, false, ".");
            path.with_file_name(folder.as_deref().unwrap_or("v00"))
        });

        let mode = console::select("Select mode", &MODES, 0)?;
        let pattern = if mode % 2 == 1 {
            console::info(
                "A regex is only needed when the page number is neither a bare number nor the \
                 standard `p001`/`p001-002` naming",
            );
            Some(console::text("Enter regex", DEFAULT_REGEX, page_regex)?)
        } else {
            None
        };
        let custom = if mode >= 2 {
            console::info("Please input the custom page mapping");
            custom_pages(questions::pages_with("Page filename match")?)
        } else {
            Vec::new()
        };
        let rules = PageRules::new(custom, pattern.as_deref())?;
        // A name without a page number is found before the chapters are typed in.
        collect_source_pages(path, &rules).wrap_err_with(|| cannot_split(path))?;

        let titled = console::confirm("Does this volume have chapter titles?", false)?;
        let chapters = questions::chapter_ranges(titled, self.per_chapter_volume, volume)?;
        split(
            path,
            &output,
            &chapters,
            volume,
            &rules,
            self.force.force,
            || console::confirm("Write the chapters anyway?", false),
        )
    }
}

/// Everything `manualsplit` does once its questions are answered. `go_on` is asked when the
/// ranges do not fit the pages.
pub fn split(
    path: &Path,
    output: &Path,
    chapters: &[ChapterRange],
    volume: Option<Volume>,
    rules: &PageRules,
    overwrite: bool,
    go_on: impl FnOnce() -> color_eyre::Result<bool>,
) -> color_eyre::Result<()> {
    let pages = collect_source_pages(path, rules).wrap_err_with(|| cannot_split(path))?;
    let coverage = validate_source_coverage(chapters, &pages);
    for (found, what) in [
        (&coverage.unassigned_pages, "in no chapter and left out"),
        (
            &coverage.overlapping_pages,
            "in more than one chapter, going to the first one listed",
        ),
        (
            &coverage.out_of_bounds_pages,
            "in a chapter but not in the source",
        ),
    ] {
        if !found.is_empty() {
            console::warn(&format!(
                "{} {what}: {}",
                plural(found.len(), "page"),
                format_page_numbers(found.iter().copied(), Some(8))
            ));
        }
    }
    if !coverage.ok() && !go_on()? {
        console::skipped("Nothing was written");
        return Ok(());
    }

    console::info(&format!(
        "Splitting {} into chapter archives",
        path.display()
    ));
    let report = split_chapters(
        path,
        output,
        chapters,
        volume,
        rules,
        &SplitOptions {
            overwrite,
            cancel: console::watch_ctrl_c()?,
        },
        &mut Created,
    );
    if let Some(stopped) = report
        .as_ref()
        .err()
        .and_then(|error| split_stopped(error, 0))
    {
        return Err(stopped);
    }
    let report = report.wrap_err_with(|| cannot_split(path))?;
    summarize(&report, path, output);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fragment_given_again_replaces_its_page() {
        let answers = vec![(0, "cover".into()), (9, "end".into()), (1, "cover".into())];
        assert_eq!(
            custom_pages(answers),
            [("cover".to_owned(), 1), ("end".to_owned(), 9)]
        );
    }
}
