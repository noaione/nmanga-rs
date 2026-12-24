//! `pdf expand` and `pdf wide`, from `cli/pdf_stuff.py`.

use std::fs;
use std::io::{self, BufWriter};
use std::path::PathBuf;

use clap::{Args, Subcommand};
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::export::write_with;
use nmanga_core::number::{PageSelection, format_page_numbers};
use nmanga_ebook::pdf::{BoxKind, Change, Outcome, PdfFile, Side};

use super::plural;
use crate::options::{ArchiveArg, ForceArg, one_of, output_file};
use crate::{UsageError, console};

#[derive(Debug, Subcommand)]
pub enum Pdf {
    /// Expand a PDF page bounding box by a fixed amount and write a new PDF
    Expand(Expand),
    /// Detect spread pages cropped down to a fraction of the MediaBox and expand the box back out
    Wide(Wide),
}

#[derive(Debug, Args)]
pub struct Expand {
    #[command(flatten)]
    files: Files,
    /// Amount to expand the box by, in PDF points (72pt = 1 inch). Accepts 1 to 4 numbers as a
    /// CSS-like shorthand: `10` (all sides), `10/20` (top/bottom, left/right), `10/20/30` (top,
    /// left/right, bottom), or `10/20/30/40` (top, right, bottom, left)
    #[arg(
        short,
        long,
        value_name = "TOP/RIGHT/BOTTOM/LEFT",
        value_parser = shorthand,
        allow_hyphen_values = true,
        help_heading = "Expansion Options"
    )]
    expand: [f64; 4],
    #[command(flatten)]
    input: Input,
}

#[derive(Debug, Args)]
pub struct Wide {
    #[command(flatten)]
    files: Files,
    /// Which side to expand towards on detected wide pages
    #[arg(
        short,
        long,
        value_parser = one_of([("left", Side::Left), ("right", Side::Right)]),
        default_value = "right",
        help_heading = "Expansion Options"
    )]
    side: Side,
    /// A page is considered wide if its MediaBox is at least this many times wider than its box
    #[arg(
        long,
        alias = "fc",
        value_name = "FLOAT RANGE x>1.0",
        value_parser = factor,
        allow_negative_numbers = true,
        default_value = "2.0",
        help_heading = "Expansion Options"
    )]
    factor: f64,
    #[command(flatten)]
    input: Input,
}

#[derive(Debug, Args)]
struct Files {
    #[command(flatten)]
    archive: ArchiveArg,
    /// The file to save the results
    #[arg(
        short,
        long,
        value_name = "FILE",
        value_parser = output_file(),
        help_heading = "Output Options"
    )]
    output: PathBuf,
}

#[derive(Debug, Args)]
struct Input {
    /// Pages to change, e.g. `1`, `1,3`, `2-5`, `odd`, `even`, `odd,10-12` (default: all pages)
    #[arg(
        short,
        long,
        value_name = "1-5,10,odd,even,...",
        help_heading = "Input Options"
    )]
    pages: Option<PageSelection>,
    /// Which PDF box to change
    #[arg(
        short = 'b',
        long = "box",
        value_parser = one_of([
            ("crop", BoxKind::Crop),
            ("media", BoxKind::Media),
            ("bleed", BoxKind::Bleed),
            ("trim", BoxKind::Trim),
            ("art", BoxKind::Art),
        ]),
        default_value = "crop",
        help_heading = "Input Options"
    )]
    kind: BoxKind,
    #[command(flatten)]
    force: ForceArg,
}

/// The top, right, bottom and left, given as in CSS.
fn shorthand(text: &str) -> Result<[f64; 4], &'static str> {
    let numbers = text
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().ok().filter(|number: &f64| number.is_finite()))
        .collect::<Option<Vec<f64>>>();
    match numbers.as_deref() {
        Some(&[all]) => Ok([all; 4]),
        Some(&[vertical, horizontal]) => Ok([vertical, horizontal, vertical, horizontal]),
        Some(&[top, horizontal, bottom]) => Ok([top, horizontal, bottom, horizontal]),
        Some(&[top, right, bottom, left]) => Ok([top, right, bottom, left]),
        _ => Err("expected 1 to 4 numbers, such as 10 or 10/20"),
    }
}

fn factor(text: &str) -> Result<f64, &'static str> {
    let factor = text.parse().ok();
    factor
        .filter(|factor: &f64| factor.is_finite() && *factor > 1.0)
        .ok_or("not a number above 1")
}

impl Pdf {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Expand(command) => {
                let change = Change::Expand(command.expand);
                run(command.files, command.input, change)
            }
            Self::Wide(command) => {
                let change = Change::Widen {
                    side: command.side,
                    factor: command.factor,
                };
                run(command.files, command.input, change)
            }
        }
    }
}

fn run(files: Files, input: Input, change: Change) -> color_eyre::Result<()> {
    let (path, output) = (&files.archive.path, &files.output);
    let is_pdf = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        let message = format!("{} is not a .pdf file", path.display());
        return Err(UsageError(message).into());
    }
    if output.exists() && !input.force.force {
        let message = format!(
            "{} already exists, use --force to overwrite it",
            output.display()
        );
        return Err(UsageError(message).into());
    }

    let cannot = || format!("cannot use {}, nothing was written", path.display());
    let data = fs::read(path).wrap_err_with(cannot)?;
    let mut document = PdfFile::open(data).wrap_err_with(cannot)?;

    if document.is_repaired() {
        console::warn(
            "this PDF is damaged, look through the result before you delete the original",
        );
    }
    let total = document.page_count();
    let pages = match &input.pages {
        Some(selection) => {
            let beyond = format_page_numbers(selection.beyond(total), Some(8));
            if !beyond.is_empty() {
                console::warn(&format!(
                    "there are only {}, so these are left out: {beyond}",
                    plural(total as usize, "page")
                ));
            }
            selection.within(total)
        }
        None => (1..=total).collect(),
    };
    ensure!(
        !pages.is_empty(),
        "none of the pages to change are in {}, which has {}\nNothing was written.",
        path.display(),
        plural(total as usize, "page")
    );

    let outcome = document
        .change(&pages, input.kind, change)
        .wrap_err_with(cannot)?;
    if !outcome.changed.is_empty() && document.is_signed() {
        console::warn("this PDF is signed, and the signature is not valid for the changed file");
    }
    report_stuck(&outcome, input.kind, change);

    let save = || format!("cannot save {}", output.display());
    if let Some(folder) = output
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty())
    {
        fs::create_dir_all(folder).wrap_err_with(save)?;
    }
    write_with(output, |file| {
        let out = BufWriter::new(file.try_clone()?);
        document.write(out).map_err(io::Error::other)?;
        // This may be the only copy, replacing itself.
        file.sync_all()
    })
    .wrap_err_with(save)?;

    let changed = plural(outcome.changed.len(), "page");
    let saved = format!("saved to {}", output.display());
    console::done(&match change {
        Change::Expand(_) => format!("Expanded {changed}, {saved}"),
        Change::Widen { .. } if outcome.changed.is_empty() => format!("Widened {changed}, {saved}"),
        Change::Widen { .. } => {
            let numbers = format_page_numbers(outcome.changed.iter().copied(), Some(8));
            format!("Widened {changed} ({numbers}), {saved}")
        }
    });
    Ok(())
}

fn report_stuck(outcome: &Outcome, kind: BoxKind, change: Change) {
    let Outcome { changed, stuck } = outcome;
    if stuck.is_empty() {
        if changed.is_empty() && matches!(change, Change::Widen { .. }) {
            console::warn("found no wide pages, the output is the same as the input");
        }
        return;
    }
    let pages = plural(stuck.len(), "page");
    let numbers = format_page_numbers(stuck.iter().copied(), Some(8));
    let kind = kind.name();
    console::warn(&match change {
        Change::Expand(_) => format!(
            "nothing to expand on {pages}, the {kind} is already at the edge of the MediaBox: \
             {numbers}"
        ),
        Change::Widen { side, .. } => {
            let side = match side {
                Side::Left => "left",
                Side::Right => "right",
            };
            format!(
                "nothing to widen on the {side} of {pages}, the margin there is no larger than \
                 on the other side: {numbers}"
            )
        }
    });
}
