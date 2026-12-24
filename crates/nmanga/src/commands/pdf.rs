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
use nmanga_ebook::pdf::render::{ReplacedFont, Replacement};
use nmanga_ebook::pdf::{
    BoxKind, Boxes, Change, CropTo, DrawnImage, Outcome, PdfFile, Rect, Repeated, Side,
};

use super::plural;
use crate::console::Cell;
use crate::options::{
    ArchiveArg, ForceArg, RequiredOutputFolderArg, ShortThreadsArg, one_of, output_file,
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
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    pages: Pages,
    /// The most dots per inch that a page can have, those with more get smaller
    #[arg(
        long,
        alias = "md",
        value_name = "INTEGER RANGE 36<=x<=2400",
        value_parser = clap::value_parser!(u32).range(36..=2400),
        allow_negative_numbers = true
    )]
    max_dpi: Option<u32>,
    /// Show black ink as the dark gray that it is on paper
    #[arg(long)]
    no_fix_black: bool,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    force: ForceArg,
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
        for page in pages {
            boxes.push((page, document.boxes(page).wrap_err_with(cannot)?));
            // One page that cannot be read is no reason to hide the others.
            match document.images(page) {
                Ok(found) => images.push((page, rows(&found))),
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

/// How a page was saved.
enum Saved {
    Rendered {
        is_incomplete: bool,
        replaced: Vec<ReplacedFont>,
    },
    Copied,
    Skipped,
}

impl Render {
    fn run(self) -> color_eyre::Result<()> {
        let path = &self.archive.path;
        let output = &self.output.output;
        let cannot = || format!("cannot render {}", path.display());
        let document = open(path, cannot)?;
        let pages = self.pages.of(path, document.page_count())?;
        let renderer = document
            .renderer(self.max_dpi.map(f64::from), !self.no_fix_black)
            .wrap_err_with(cannot)?;
        fs::create_dir_all(output)
            .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;

        let force = self.force.force;
        let save = |&number: &u32| -> color_eyre::Result<Saved> {
            let file = |extension| output.join(format!("i_{number:04}.{extension}"));
            let (png, jpeg) = (file("png"), file("jpg"));
            let exists = |path: &Path| path.symlink_metadata().is_ok();
            if !force && (exists(&png) || exists(&jpeg)) {
                return Ok(Saved::Skipped);
            }
            let page = renderer.page(number)?;
            jobs::count(page.size);
            let (to, other) = if page.is_jpeg {
                (jpeg, png)
            } else {
                (png, jpeg)
            };
            write_bytes(&to, &page.data)
                .wrap_err_with(|| format!("cannot write {}", to.display()))?;
            // With other options before, the same page can have been the other one.
            if exists(&other) {
                fs::remove_file(&other)
                    .wrap_err_with(|| format!("cannot replace {}", other.display()))?;
            }
            Ok(match page.is_jpeg {
                true => Saved::Copied,
                false => Saved::Rendered {
                    is_incomplete: page.is_incomplete,
                    replaced: page.replaced,
                },
            })
        };
        let results = jobs::run("Rendering", &pages, self.threads.threads, save)?;

        let (mut rendered, mut copied, mut skipped) = (0, 0, 0);
        let (mut incomplete, mut failed) = (Vec::new(), Vec::new());
        let mut fonts: BTreeMap<ReplacedFont, Vec<u32>> = BTreeMap::new();
        for (number, result) in pages.into_iter().zip(results) {
            match result {
                Ok(Saved::Rendered {
                    is_incomplete,
                    replaced,
                }) => {
                    rendered += 1;
                    for font in replaced {
                        fonts.entry(font).or_default().push(number);
                    }
                    incomplete.extend(is_incomplete.then_some(number));
                }
                Ok(Saved::Copied) => copied += 1,
                Ok(Saved::Skipped) => skipped += 1,
                Err(error) => failed.push((number, error)),
            }
        }
        let total = rendered + copied;
        if total > 0 {
            let made: Vec<String> = [(rendered, "rendered"), (copied, "copied")]
                .into_iter()
                .filter(|(count, _)| *count > 0)
                .map(|(count, word)| format!("{count} {word}"))
                .collect();
            console::done(&format!(
                "Saved {} to {}: {}",
                plural(total, "page"),
                output.display(),
                made.join(", ")
            ));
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
