//! The `pdf` commands. `pdf expand` and `pdf wide` are from `cli/pdf_stuff.py`, the others take
//! their ideas from `npdf`.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use color_eyre::eyre::{WrapErr, bail, ensure};
use nmanga_core::export::{write_bytes, write_with};
use nmanga_core::number::{PageSelection, format_page_numbers};
use nmanga_ebook::pdf::render::{Options, RenderedPage, ReplacedFont, Replacement, Shades};
use nmanga_ebook::pdf::{
    BoxKind, Boxes, Change, CropTo, DrawnImage, Outcome, PdfFile, Rect, Repeated, Side,
};

use super::colorama::color_model;
use super::optimize::bytes;
use super::plural;
use crate::console::Cell;
use crate::options::{
    ArchiveArg, ForceArg, ShortThreadsArg, existing_file, one_of, output_file, output_folder,
    percentage,
};
use crate::{UsageError, console, jobs};

#[derive(Debug, Subcommand)]
pub enum Pdf {
    /// Expand a PDF page bounding box by a fixed amount and write a new PDF
    Expand(Expand),
    /// Detect spread pages cropped down to a fraction of the MediaBox and expand the box back out
    Wide(Wide),
    /// Show another box of the pages, such as the TrimBox, and write a new PDF
    Recrop(Recrop),
    /// Show the page boxes and images of a PDF
    Inspect(Inspect),
    /// Remove an image that is on many pages and write a new PDF
    Unwatermark(Unwatermark),
    /// Make black real black again where it was exported as a dark RGB, and write a new PDF
    FixBlack(FixBlack),
    /// Save the pages of a PDF as images
    Render(Render),
}

#[derive(Debug, Args)]
pub struct Render {
    #[command(flatten)]
    archive: ArchiveArg,
    /// The folder to save the results. Not needed with `--dry-run`
    #[arg(
        short,
        long,
        value_name = "DIRECTORY",
        value_parser = output_folder(),
        required_unless_present = "dry_run",
        help_heading = "Output Options"
    )]
    output: Option<PathBuf>,
    /// Only show what the pages would become, which takes as long as saving them
    #[arg(long, alias = "dr", help_heading = "Output Options")]
    dry_run: bool,
    /// Save PNG files without making them as small as possible, which takes most of the time
    #[arg(long, alias = "no", help_heading = "Output Options")]
    no_optimize: bool,
    /// Number the last page as the first one, for a PDF that is in the wrong order
    #[arg(long, alias = "rv", help_heading = "Output Options")]
    reverse: bool,
    #[command(flatten)]
    pages: Pages,
    /// Which PDF box to draw, instead of the one that viewers show
    #[arg(
        long = "box",
        alias = "bx",
        value_parser = one_of([
            ("media", CropTo::Box(BoxKind::Media)),
            ("bleed", CropTo::Box(BoxKind::Bleed)),
            ("trim", CropTo::Box(BoxKind::Trim)),
            ("art", CropTo::Box(BoxKind::Art)),
        ]),
        help_heading = "Input Options"
    )]
    kind: Option<CropTo>,
    /// The most dots per inch that a page can have, or `native` for no limit. Without it that is
    /// 600, and pages that are only one image keep their size
    #[arg(
        long,
        alias = "md",
        value_name = "INTEGER RANGE 36<=x<=2400|native",
        value_parser = max_dpi,
        allow_negative_numbers = true,
        help_heading = "Size Options"
    )]
    max_dpi: Option<MaxDpi>,
    /// The same for pages in color, if they should be smaller than others
    #[arg(
        long,
        alias = "cdpi",
        value_name = "INTEGER RANGE 36<=x<=2400",
        value_parser = clap::value_parser!(u32).range(36..=2400),
        allow_negative_numbers = true,
        help_heading = "Size Options"
    )]
    color_dpi: Option<u32>,
    /// The percentage of a page that its sharpest images have to cover to give it their resolution
    #[arg(
        long,
        alias = "mc",
        value_name = "FLOAT RANGE 0<=x<=100",
        value_parser = percentage,
        allow_negative_numbers = true,
        default_value_t = 15.0,
        help_heading = "Size Options"
    )]
    min_coverage: f64,
    /// How many bits the shades of gray pages have to fit in, such as 4 for 16 shades. `auto` finds
    /// the fewest from 4 to 6 with which a page still looks the same (default: all shades)
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=8|auto",
        value_parser = shades,
        allow_negative_numbers = true,
        help_heading = "Color Options"
    )]
    bits: Option<Shades>,
    /// The `.mclrpack` model that says which pages are only gray, to save them as that
    #[arg(
        long,
        alias = "clm",
        value_name = "FILE",
        value_parser = existing_file(),
        help_heading = "Color Options"
    )]
    color_model: Option<PathBuf>,
    /// Show black ink as the dark gray that it is on paper
    #[arg(long, help_heading = "Color Options")]
    no_fix_black: bool,
    /// Let spot inks hide what is below them, also on pages that say that they are on top of it
    #[arg(long, alias = "nov", help_heading = "Color Options")]
    no_overprint: bool,
    /// Draw a page that is only one JPEG too, instead of copying the JPEG
    #[arg(long, alias = "nc")]
    no_copy: bool,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Clone, Copy)]
enum MaxDpi {
    Native,
    Dots(u32),
}

fn max_dpi(text: &str) -> Result<MaxDpi, &'static str> {
    if text.eq_ignore_ascii_case("native") {
        return Ok(MaxDpi::Native);
    }
    let dots = text.parse().ok().filter(|dots| (36..=2400).contains(dots));
    dots.map(MaxDpi::Dots)
        .ok_or("not `native` or a number from 36 to 2400")
}

fn shades(text: &str) -> Result<Shades, &'static str> {
    if text.eq_ignore_ascii_case("auto") {
        return Ok(Shades::Auto);
    }
    let bits = text.parse().ok().filter(|bits| (1..=8).contains(bits));
    bits.map(Shades::Bits)
        .ok_or("not `auto` or a number from 1 to 8")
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
pub struct Recrop {
    #[command(flatten)]
    files: Files,
    /// What to show: one of the boxes, `smallest` for what all boxes of a page share, or
    /// `original` for what it was before the first `recrop`
    #[arg(
        short,
        long,
        value_parser = one_of([
            ("trim", CropTo::Box(BoxKind::Trim)),
            ("art", CropTo::Box(BoxKind::Art)),
            ("bleed", CropTo::Box(BoxKind::Bleed)),
            ("media", CropTo::Box(BoxKind::Media)),
            ("smallest", CropTo::Smallest),
            ("original", CropTo::Original),
        ]),
        help_heading = "Crop Options"
    )]
    to: CropTo,
    #[command(flatten)]
    pages: Pages,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Inspect {
    #[command(flatten)]
    archive: ArchiveArg,
    #[command(flatten)]
    pages: Pages,
}

#[derive(Debug, Args)]
pub struct Unwatermark {
    #[command(flatten)]
    files: Files,
    /// The images to remove, by their object number. Without it, you are shown the images that
    /// repeat and asked
    #[arg(
        short,
        long,
        value_name = "NUMBER,...",
        value_delimiter = ',',
        help_heading = "Input Options"
    )]
    remove: Vec<u32>,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct FixBlack {
    #[command(flatten)]
    archive: ArchiveArg,
    /// The file to save the results. Not needed with `--dry-run`
    #[arg(
        short,
        long,
        value_name = "FILE",
        value_parser = output_file(),
        required_unless_present = "dry_run",
        help_heading = "Output Options"
    )]
    output: Option<PathBuf>,
    /// Only show what would change
    #[arg(long, help_heading = "Output Options")]
    dry_run: bool,
    #[command(flatten)]
    force: ForceArg,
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
struct Pages {
    /// The pages to use, e.g. `1`, `1,3`, `2-5`, `odd`, `even`, `odd,10-12` (default: all pages)
    #[arg(
        short,
        long,
        value_name = "1-5,10,odd,even,...",
        help_heading = "Input Options"
    )]
    pages: Option<PageSelection>,
}

#[derive(Debug, Args)]
struct Input {
    #[command(flatten)]
    pages: Pages,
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
            Self::Recrop(command) => command.run(),
            Self::Inspect(command) => command.run(),
            Self::Unwatermark(command) => command.run(),
            Self::FixBlack(command) => command.run(),
            Self::Render(command) => command.run(),
        }
    }
}

/// `cannot` is what to say if it fails.
fn open(path: &Path, cannot: impl Fn() -> String) -> color_eyre::Result<PdfFile> {
    let is_pdf = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"));
    if !is_pdf {
        let message = format!("{} is not a .pdf file", path.display());
        return Err(UsageError(message).into());
    }
    let data = fs::read(path).wrap_err_with(&cannot)?;
    PdfFile::open(data).wrap_err_with(cannot)
}

impl Files {
    /// Opens the PDF, unless the result cannot be saved.
    fn open(&self, force: &ForceArg) -> color_eyre::Result<PdfFile> {
        if self.output.exists() && !force.force {
            let message = format!(
                "{} already exists, use --force to overwrite it",
                self.output.display()
            );
            return Err(UsageError(message).into());
        }
        open(&self.archive.path, || self.cannot())
    }

    fn cannot(&self) -> String {
        format!(
            "cannot use {}, nothing was written",
            self.archive.path.display()
        )
    }

    fn save(&self, document: &mut PdfFile) -> color_eyre::Result<()> {
        let output = &self.output;
        if document.is_repaired() {
            console::warn(
                "this PDF is damaged, look through the result before you delete the original",
            );
        }
        if document.is_changed() && document.is_signed() {
            console::warn(
                "this PDF is signed, and the signature is not valid for the changed file",
            );
        }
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
        .wrap_err_with(save)
    }
}

impl Pages {
    /// The pages that were picked and are there, which is at least one.
    fn of(&self, path: &Path, total: u32) -> color_eyre::Result<Vec<u32>> {
        let Some(selection) = &self.pages else {
            return Ok((1..=total).collect());
        };
        let has = plural(total as usize, "page");
        let beyond = format_page_numbers(selection.beyond(total), Some(8));
        if !beyond.is_empty() {
            console::warn(&format!(
                "there are only {has}, so these are left out: {beyond}"
            ));
        }
        let pages = selection.within(total);
        ensure!(
            !pages.is_empty(),
            "none of the pages are in {}, which has {has}",
            path.display()
        );
        Ok(pages)
    }
}

fn run(files: Files, input: Input, change: Change) -> color_eyre::Result<()> {
    let mut document = files.open(&input.force)?;
    let pages = input.pages.of(&files.archive.path, document.page_count())?;
    let outcome = document
        .change(&pages, input.kind, change)
        .wrap_err_with(|| files.cannot())?;
    report_stuck(&outcome, input.kind, change);
    files.save(&mut document)?;

    let changed = plural(outcome.changed.len(), "page");
    let saved = format!("saved to {}", files.output.display());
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

impl Recrop {
    fn run(self) -> color_eyre::Result<()> {
        let mut document = self.files.open(&self.force)?;
        let pages = self
            .pages
            .of(&self.files.archive.path, document.page_count())?;
        let Outcome { changed, stuck } = document
            .recrop(&pages, self.to)
            .wrap_err_with(|| self.files.cannot())?;
        if !stuck.is_empty() {
            let why = match self.to {
                CropTo::Box(kind) => format!("there is no usable {}", kind.name()),
                CropTo::Smallest => "the boxes have nothing in common".to_owned(),
                CropTo::Original => "they were not cropped by `recrop`".to_owned(),
            };
            console::warn(&format!(
                "left {} as they were, {why}: {}",
                plural(stuck.len(), "page"),
                format_page_numbers(stuck.iter().copied(), Some(8))
            ));
        }
        if changed.is_empty() {
            console::skipped("There is nothing to crop, so nothing was written");
            return Ok(());
        }
        self.files.save(&mut document)?;
        console::done(&format!(
            "Cropped {}, saved to {}",
            plural(changed.len(), "page"),
            self.files.output.display()
        ));
        Ok(())
    }
}

/// Puts pages next to each other that have the same rows into one.
fn grouped<T: PartialEq>(pages: impl IntoIterator<Item = (u32, T)>) -> Vec<(String, T)> {
    let mut groups: Vec<(u32, u32, T)> = Vec::new();
    for (page, value) in pages {
        match groups.last_mut() {
            Some((_, last, same)) if *last + 1 == page && *same == value => *last = page,
            _ => groups.push((page, page, value)),
        }
    }
    let name = |(first, last, value)| (format_page_numbers(first..=last, None), value);
    groups.into_iter().map(name).collect()
}

/// What an image is, for the columns "size", "color", "bits" and "stored as".
fn about(image: &DrawnImage) -> [String; 4] {
    let mask = if image.masked { " +mask" } else { "" };
    [
        format!("{}x{}", image.width, image.height),
        format!("{}{mask}", image.color),
        image.bits.map_or_else(String::new, |bits| bits.to_string()),
        image.format.clone(),
    ]
}

fn percent(share: f64) -> String {
    match share * 100.0 {
        some if some > 0.0 && some < 1.0 => "<1%".to_owned(),
        share => format!("{share:.0}%"),
    }
}

impl Inspect {
    fn run(self) -> color_eyre::Result<()> {
        let path = &self.archive.path;
        let cannot = || format!("cannot read {}", path.display());
        let mut document = open(path, cannot)?;
        if document.is_repaired() {
            console::warn("this PDF is damaged, so some of this may be wrong");
        }
        if document.is_signed() {
            console::warn("this PDF is signed, and changing it makes the signature not valid");
        }
        let total = document.page_count();
        let pages = self.pages.of(path, total)?;

        let mut boxes = Vec::new();
        let mut images = Vec::new();
        let mut inks: BTreeMap<String, [Vec<u32>; 2]> = BTreeMap::new();
        for page in pages {
            boxes.push((page, document.boxes(page).wrap_err_with(cannot)?));
            // One page that cannot be read is no reason to hide the others.
            match document.images(page) {
                Ok(found) => {
                    images.push((page, rows(&found)));
                    for (ink, is_over) in document.spot_inks(page).wrap_err_with(cannot)? {
                        let [all, over] = inks.entry(ink).or_default();
                        all.push(page);
                        over.extend(is_over.then_some(page));
                    }
                }
                Err(error) => console::warn(&format!("{:#}", color_eyre::Report::new(error))),
            }
        }

        let show = |rect: Option<Rect>| {
            rect.map_or_else(String::new, |[x0, y0, x1, y1]| {
                let short = |value: f64| (value * 100.0).round() / 100.0 + 0.0;
                format!(
                    "{}x{} at {},{}",
                    short(x1 - x0),
                    short(y1 - y0),
                    short(x0),
                    short(y0)
                )
            })
        };
        let rows: Vec<Vec<Cell>> = grouped(boxes)
            .into_iter()
            .map(|(pages, boxes)| {
                let Boxes { turned, .. } = boxes;
                let turned = (turned > 0).then(|| format!("{turned}°"));
                let mut row: Vec<Cell> = vec![pages.into()];
                row.extend(
                    [
                        boxes.media,
                        boxes.crop,
                        boxes.bleed,
                        boxes.trim,
                        boxes.art,
                        boxes.original,
                    ]
                    .map(|rect| show(rect).into()),
                );
                row.push(turned.unwrap_or_default().into());
                row
            })
            .collect();
        let headers = [
            "pages", "media", "crop", "bleed", "trim", "art", "original", "turned",
        ];
        let title = format!(
            "Boxes of {}, {}, in points:",
            console::file_name(path),
            plural(total as usize, "page")
        );
        console::table(&title, &headers, &rows);

        let rows: Vec<Vec<Cell>> = grouped(images)
            .into_iter()
            .flat_map(|(pages, rows)| {
                rows.into_iter().enumerate().map(move |(at, row)| {
                    // The pages are only on the first of their rows.
                    let pages = if at == 0 {
                        pages.clone()
                    } else {
                        String::new()
                    };
                    std::iter::once(pages).chain(row).map(Cell::from).collect()
                })
            })
            .collect();
        let headers = [
            "pages",
            "size",
            "color",
            "bits",
            "stored as",
            "dpi",
            "of page",
            "times",
        ];
        console::table("Images:", &headers, &rows);

        if !inks.is_empty() {
            let rows: Vec<Vec<Cell>> = inks
                .into_iter()
                .map(|(ink, pages)| {
                    let [all, over] = pages.map(|pages| match pages.is_empty() {
                        true => "none".to_owned(),
                        false => format_page_numbers(pages, Some(8)),
                    });
                    [ink, all, over].map(Cell::from).into_iter().collect()
                })
                .collect();
            let headers = ["ink", "pages", "on top of other inks"];
            console::table("Spot inks:", &headers, &rows);
        }

        // Only in memory, this command does not write.
        if document.fix_black().is_ok() && document.is_changed() {
            console::warn(
                "some black is stored as a dark RGB, `pdf fix-black --dry-run` shows where",
            );
        }
        Ok(())
    }
}

/// The images of a page. The same ones are counted, as some pages are made of many small pieces.
fn rows(images: &[DrawnImage]) -> Vec<[String; 7]> {
    if images.is_empty() {
        let mut row = <[String; 7]>::default();
        row[0] = "no images".to_owned();
        return vec![row];
    }
    let mut counted: Vec<([String; 6], usize)> = Vec::new();
    for image in images {
        let [size, color, bits, format] = about(image);
        let dpi = match image.dpi {
            Some([across, down]) if across.abs_diff(down) <= 1 => across.max(down).to_string(),
            Some([across, down]) => format!("{across}x{down}"),
            None => String::new(),
        };
        let row = [size, color, bits, format, dpi, percent(image.share)];
        match counted.iter_mut().find(|(same, _)| *same == row) {
            Some((_, times)) => *times += 1,
            None => counted.push((row, 1)),
        }
    }
    counted
        .into_iter()
        .map(|([size, color, bits, format, dpi, share], times)| {
            let times = if times > 1 {
                times.to_string()
            } else {
                String::new()
            };
            [size, color, bits, format, dpi, share, times]
        })
        .collect()
}

impl Unwatermark {
    fn run(self) -> color_eyre::Result<()> {
        let mut document = self.files.open(&self.force)?;
        let found = document
            .repeated_images()
            .wrap_err_with(|| self.files.cannot())?;
        ensure!(
            !found.is_empty(),
            "no image is on more than one page, so there is nothing to remove\n\
             A watermark that is text or lines, or part of the page image, is not found."
        );
        let picked = if self.remove.is_empty() {
            ask(&found, document.page_count())?
        } else {
            let find = |&number: &u32| {
                let image = found.iter().find(|image| image.has_object(number));
                image.ok_or(number)
            };
            match self.remove.iter().map(find).collect() {
                Ok(picked) => picked,
                Err(number) => bail!(
                    "no image with the number {number} is on more than one page, nothing was \
                     written\nLeave out --remove to see those that are."
                ),
            }
        };
        if picked.is_empty() {
            console::skipped("No image was picked, so nothing was written");
            return Ok(());
        }
        let pages = document
            .remove_images(&picked)
            .wrap_err_with(|| self.files.cannot())?;
        self.files.save(&mut document)?;
        console::done(&format!(
            "Removed {} from {}, saved to {}",
            plural(picked.len(), "image"),
            plural(pages.len(), "page"),
            self.files.output.display()
        ));
        Ok(())
    }
}

/// Of a page without `--max-dpi`.
const MAX_DPI: f64 = 600.0;

impl Render {
    fn options(&self) -> Result<Options, UsageError> {
        let (most, shrink_scans) = match self.max_dpi {
            None => (Some(MAX_DPI), false),
            Some(MaxDpi::Native) => (None, false),
            Some(MaxDpi::Dots(dots)) => (Some(f64::from(dots)), true),
        };
        Ok(Options {
            most,
            shrink_scans,
            most_in_color: self.color_dpi.map(f64::from),
            coverage: self.min_coverage / 100.0,
            black: !self.no_fix_black,
            overprint: !self.no_overprint,
            copy: !self.no_copy,
            model: self.color_model.as_deref().map(color_model).transpose()?,
            shades: self.bits.unwrap_or(Shades::All),
            optimize: !self.no_optimize,
        })
    }

    fn run(self) -> color_eyre::Result<()> {
        let path = &self.archive.path;
        let cannot = || format!("cannot render {}", path.display());
        let options = self.options()?;
        let mut document = open(path, cannot)?;
        let count = document.page_count();
        let pages = self.pages.of(path, count)?;
        if let Some(to) = self.kind {
            let Outcome { stuck, .. } = document.recrop(&pages, to).wrap_err_with(cannot)?;
            if !stuck.is_empty() {
                console::warn(&format!(
                    "{} without that box, so the usual one is used: {}",
                    plural(stuck.len(), "page"),
                    format_page_numbers(stuck.iter().copied(), Some(8))
                ));
            }
        }
        let renderer = document.renderer(options).wrap_err_with(cannot)?;
        let output = self.output.as_deref().filter(|_| !self.dry_run);
        if let Some(output) = output {
            fs::create_dir_all(output)
                .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
        }

        let force = self.force.force;
        // Gives None for a page that exists.
        let save = |&number: &u32| -> color_eyre::Result<Option<(RenderedPage, usize)>> {
            let name = if self.reverse {
                count + 1 - number
            } else {
                number
            };
            let file = |folder: &Path, extension| folder.join(format!("i_{name:04}.{extension}"));
            // With other options before, the same page can have been another one.
            let existing: Vec<PathBuf> = output
                .into_iter()
                .flat_map(|folder| ["png", "jpg"].map(|extension| file(folder, extension)))
                .filter(|path| path.symlink_metadata().is_ok())
                .collect();
            if !force && !existing.is_empty() {
                return Ok(None);
            }
            let mut page = renderer.page(number)?;
            jobs::count(page.size);
            let data = std::mem::take(&mut page.data);
            if let Some(folder) = output {
                let to = file(folder, if page.is_copy { "jpg" } else { "png" });
                write_bytes(&to, &data)
                    .wrap_err_with(|| format!("cannot write {}", to.display()))?;
                for old in existing.iter().filter(|old| **old != to) {
                    fs::remove_file(old)
                        .wrap_err_with(|| format!("cannot replace {}", old.display()))?;
                }
            }
            Ok(Some((page, data.len())))
        };
        let results = jobs::run("Rendering", &pages, self.threads.threads, save)?;

        let (mut rendered, mut copied, mut skipped, mut size) = (0, 0, 0, 0);
        let (mut incomplete, mut failed) = (Vec::new(), Vec::new());
        let mut rows = Vec::new();
        let mut fonts: BTreeMap<ReplacedFont, Vec<u32>> = BTreeMap::new();
        for (number, result) in pages.into_iter().zip(results) {
            let (page, length) = match result {
                Ok(Some(saved)) => saved,
                Ok(None) => {
                    skipped += 1;
                    continue;
                }
                Err(error) => {
                    failed.push((number, error));
                    continue;
                }
            };
            size += length;
            if page.is_copy {
                copied += 1;
            } else {
                rendered += 1;
            }
            let row = [
                number.to_string(),
                format!("{}x{}", page.size.0, page.size.1),
                format!("{:.0}", page.dpi),
                if page.is_gray { "gray" } else { "color" }.to_owned(),
                if page.is_copy { "copied" } else { "rendered" }.to_owned(),
                bytes(length),
            ];
            rows.push(row.into_iter().map(Cell::from).collect::<Vec<_>>());
            for font in page.replaced {
                fonts.entry(font).or_default().push(number);
            }
            incomplete.extend(page.is_incomplete.then_some(number));
        }
        let total = rendered + copied;
        if total > 0 {
            let made: Vec<String> = [(rendered, "rendered"), (copied, "copied")]
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, word)| format!("{count} {word}"))
                .collect();
            let made = format!("{}, {}", made.join(", "), bytes(size));
            let total = plural(total, "page");
            match output {
                Some(output) => {
                    console::done(&format!("Saved {total} to {}: {made}", output.display()));
                }
                None => {
                    let headers = ["page", "size", "DPI", "color", "how", "file"];
                    console::table("Pages:", &headers, &rows);
                    console::done(&format!("Nothing was saved, {total} would be: {made}"));
                }
            }
        }
        if skipped > 0 {
            console::skipped(&format!(
                "Skipped {} that exist already, `-f` replaces them",
                plural(skipped, "page")
            ));
        }
        if !fonts.is_empty() {
            let mut text = "some fonts are not in the PDF and not installed, so their text looks \
                            different:"
                .to_owned();
            for (ReplacedFont { name, by }, pages) in fonts {
                let by = match by {
                    Replacement::Installed(other) => format!("drawn with {other}"),
                    Replacement::BuiltIn => "drawn with a built-in font".to_owned(),
                    Replacement::Nothing => "no installed font has its letters".to_owned(),
                };
                let pages = format_page_numbers(pages, Some(8));
                text += &format!("\n{name}: {by}, on {pages}");
            }
            console::warn(&text);
        }
        if !incomplete.is_empty() {
            console::warn(&format!(
                "a font, an image or something else could not be read on {}: {}",
                plural(incomplete.len(), "page"),
                format_page_numbers(incomplete, Some(8))
            ));
        }
        if let Some((_, first)) = failed.first() {
            console::warn(&format!(
                "could not render {}: {}\nThe first one: {first:#}",
                plural(failed.len(), "page"),
                format_page_numbers(failed.iter().map(|(number, _)| *number), Some(8))
            ));
        }
        ensure!(
            failed.is_empty(),
            "could not render every page of {}",
            path.display()
        );
        Ok(())
    }
}

impl FixBlack {
    fn run(self) -> color_eyre::Result<()> {
        let path = &self.archive.path;
        let cannot = || format!("cannot use {}, nothing was written", path.display());
        let files = self.output.filter(|_| !self.dry_run).map(|output| Files {
            archive: ArchiveArg { path: path.clone() },
            output,
        });
        let mut document = match &files {
            Some(files) => files.open(&self.force)?,
            None => open(path, cannot)?,
        };
        let fix = document.fix_black().wrap_err_with(cannot)?;
        if !document.is_changed() {
            console::skipped("No black is stored as a dark RGB, so there is nothing to fix");
            return Ok(());
        }

        let mut inks = fix.inks.clone();
        inks.sort_unstable();
        inks.dedup();
        let inks: Vec<String> = inks
            .iter()
            .map(|[r, g, b]| format!("({r}, {g}, {b})"))
            .collect();
        let row = |what: &str, count: usize, note: String| {
            (count > 0).then(|| vec![what.into(), count.to_string().into(), note.into()])
        };
        let pages = format_page_numbers(fix.stencil_pages.iter().copied(), Some(8));
        let rows: Vec<Vec<Cell>> = [
            row(
                "black inks",
                fix.inks.len(),
                format!("full black was {}", inks.join(" and ")),
            ),
            row("colors from that ink", fix.colors, String::new()),
            row("image palettes from that ink", fix.palettes, String::new()),
            row(
                "dark colors on stencil pages",
                fix.stencil_colors,
                format!("on {pages}"),
            ),
        ]
        .into_iter()
        .flatten()
        .collect();
        console::table(
            "Black that is not black:",
            &["what", "times", "note"],
            &rows,
        );
        match files {
            Some(files) => {
                files.save(&mut document)?;
                console::done(&format!("Fixed it, saved to {}", files.output.display()));
            }
            None => console::skipped("This was only a dry run, so nothing was written"),
        }
        Ok(())
    }
}

/// Shows the images that repeat, and asks which ones to remove.
fn ask(found: &[Repeated], total: u32) -> color_eyre::Result<Vec<&Repeated>> {
    let number = |image: &Repeated| {
        let number = image.image.object;
        number.map_or_else(String::new, |number| number.to_string())
    };
    let rows: Vec<Vec<Cell>> = found
        .iter()
        .map(|image| {
            let mut row: Vec<Cell> = vec![number(image).into()];
            row.extend(about(&image.image).map(Cell::from));
            row.push(percent(image.image.share).into());
            row.push(format!("{} of {total}", image.pages.len()).into());
            row.push(format_page_numbers(image.pages.iter().copied(), Some(3)).into());
            row
        })
        .collect();
    let headers = [
        "number",
        "size",
        "color",
        "bits",
        "stored as",
        "of page",
        "on pages",
        "which",
    ];
    console::table("Images on more than one page:", &headers, &rows);
    let choices: Vec<String> = found
        .iter()
        .map(|image| {
            let DrawnImage { width, height, .. } = image.image;
            let pages = plural(image.pages.len(), "page");
            format!("{}: {width}x{height} on {pages}", number(image))
        })
        .collect();
    let picked = console::pick("Which ones should be removed?", &choices)
        .wrap_err("nothing was written, pick images with --remove NUMBER")?;
    Ok(picked.into_iter().map(|at| &found[at]).collect())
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
