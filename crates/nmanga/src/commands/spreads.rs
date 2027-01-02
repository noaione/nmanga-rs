//! `spreads detect`, `spreads join` and `spreads split`, from `cli/spreads_manager.py`.
//!
//! The scans may exist nowhere else. So everything is checked before the first write, a new file
//! never replaces one, and an original only moves to `backup/` once what replaces it is written.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Write, stdout};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use clap::builder::PossibleValuesParser;
use clap::{Args, Subcommand};
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::export::write_bytes;
use nmanga_core::naming::{PageName, parse_page_name};
use nmanga_core::number::parse_spread;
use nmanga_core::rename::rename_no_replace;
use nmanga_image::codec::{self, Image, ImageError};
use nmanga_image::spreads::{self, DetectOptions, PageFeatures};

use super::{check_failed, images_in, open_from_source, open_source, plural};
use crate::console::Cell;
use crate::options::{FolderArg, PathOrArchiveArg, ShortThreadsArg};
use crate::{console, jobs};

#[derive(Debug, Subcommand)]
pub enum Spreads {
    /// Detect which consecutive pages form a spread
    Detect(Detect),
    /// Join multiple spreads into a single image
    Join(Join),
    /// Split a joined spreads into two images
    Split(Split),
}

#[derive(Debug, Args)]
pub struct Detect {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    /// Reverse the order of the spreads (manga mode)
    #[arg(short, long)]
    reverse: bool,
    #[command(flatten)]
    threads: ShortThreadsArg,
    /// Print the pairs as a JSON list instead of a table
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Args)]
pub struct Join {
    #[command(flatten)]
    folder: FolderArg,
    /// The pages of a spread such as 1-2, can be repeated
    #[arg(short, long, required = true, value_name = "A-B", value_parser = pages_of_spread)]
    spreads: Vec<SpreadPages>,
    #[command(flatten)]
    options: PageOptions,
}

#[derive(Debug, Args)]
pub struct Split {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    options: PageOptions,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
struct PageOptions {
    /// The quality of JPEG output
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=100",
        value_parser = clap::value_parser!(u8).range(1..=100),
        allow_negative_numbers = true,
        default_value_t = 100
    )]
    quality: u8,
    /// Reverse the order of the spreads (manga mode)
    #[arg(short, long)]
    reverse: bool,
    /// The format of the output, where auto keeps JPEG and makes PNG of the rest
    #[arg(
        short,
        long,
        default_value = "auto",
        value_parser = PossibleValuesParser::new(["auto", "png", "jpg"])
    )]
    format: String,
    /// Pixels of white on each side of a seam, so two pages are twice this apart
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=0",
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    gap: u32,
}

/// The page numbers of one `-s`, in page order.
#[derive(Debug, Clone)]
struct SpreadPages(Vec<u32>);

fn pages_of_spread(text: &str) -> Result<SpreadPages, &'static str> {
    parse_spread(text).map(SpreadPages)
}

/// Files that become other files.
struct Change {
    sources: Vec<PathBuf>,
    outputs: Vec<PathBuf>,
}

impl Spreads {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Detect(command) => command.run(),
            Self::Join(command) => command.run(),
            Self::Split(command) => command.run(),
        }
    }
}

/// The images with a page number in their name. The others are warned about.
fn numbered(images: &[PathBuf]) -> Vec<(&Path, PageName<'_>)> {
    let mut unnamed = Vec::new();
    let pages = images
        .iter()
        .filter_map(|path| {
            let stem = path.file_stem().and_then(OsStr::to_str);
            let page = stem.and_then(parse_page_name);
            if page.is_none() {
                unnamed.push(console::file_name(path));
            }
            Some((path.as_path(), page?))
        })
        .collect();
    if !unnamed.is_empty() {
        console::warn(&format!(
            "there is no page number in the name of {}",
            console::few(unnamed.into_iter())
        ));
    }
    pages
}

impl PageOptions {
    /// The extension of what is made of `sources`.
    fn extension<'a>(&'a self, sources: &[PathBuf]) -> &'a str {
        let jpeg = |path: &PathBuf| {
            path.extension().is_some_and(|extension| {
                extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
            })
        };
        match self.format.as_str() {
            "auto" if sources.iter().all(jpeg) => "jpg",
            "auto" => "png",
            format => format,
        }
    }

    fn encode(&self, image: &Image, output: &Path) -> Result<Vec<u8>, ImageError> {
        if output.extension() == Some(OsStr::new("jpg")) {
            codec::encode_jpeg(image, self.quality, false)
        } else {
            codec::encode_png(image)
        }
    }
}

impl Join {
    fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        let images = images_in(folder)?;
        let pages = numbered(&images);

        let mut problems = Vec::new();
        let mut asked = HashSet::new();
        let mut changes = Vec::new();
        for SpreadPages(numbers) in &self.spreads {
            let mut sources = Vec::new();
            let mut around = None;
            for &number in numbers {
                if !asked.insert(number) {
                    problems.push(format!("page {number} was given more than once"));
                    continue;
                }
                let found: Vec<_> = pages
                    .iter()
                    .filter(|(_, page)| page.first == number && page.last.is_none())
                    .collect();
                match found.as_slice() {
                    [] => problems.push(format!("there is no page {number}")),
                    [(path, page)] => {
                        sources.push(path.to_path_buf());
                        around.get_or_insert(*page);
                    }
                    found => problems.push(format!(
                        "page {number} has more than one image: {}",
                        console::few(found.iter().map(|(path, _)| console::file_name(path)))
                    )),
                }
            }
            if let (Some(first), Some(&last)) = (around, numbers.last()) {
                let extension = self.options.extension(&sources);
                let name = format!("{}.{extension}", first.joined(last));
                changes.push(Change {
                    sources,
                    outputs: vec![folder.join(name)],
                });
            }
        }
        ensure!(
            problems.is_empty(),
            "{}\nNothing was changed.",
            problems.join("\n")
        );

        let words = ("Joining", "Joined", "join");
        replace(folder, &changes, 1, words, |change| {
            let mut pages = change
                .sources
                .iter()
                .map(|path| jobs::open(path))
                .collect::<Result<Vec<_>, _>>()?;
            if self.options.reverse {
                pages.reverse();
            }
            let joined = spreads::join(&pages, self.options.gap)?;
            change
                .outputs
                .iter()
                .map(|output| self.options.encode(&joined, output))
                .collect()
        })
    }
}

impl Split {
    fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        let images = images_in(folder)?;
        let mut changes = Vec::new();
        let mut longer = Vec::new();
        for (path, page) in numbered(&images) {
            let Some(last) = page.last else { continue };
            // `p001-002-003` reads as `p001-002` with `-003` after it.
            let more = page
                .suffix
                .strip_prefix('-')
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
            if more || page.first.checked_add(1) != Some(last) {
                longer.push(console::file_name(path));
                continue;
            }
            let sources = vec![path.to_path_buf()];
            let extension = self.options.extension(&sources);
            let outputs = [page.first, last]
                .map(|number| {
                    let (prefix, suffix) = (page.prefix, page.suffix);
                    folder.join(format!("{prefix}p{number:03}{suffix}.{extension}"))
                })
                .into();
            changes.push(Change { sources, outputs });
        }
        if !longer.is_empty() {
            console::warn(&format!(
                "skipped what is not a spread of two pages: {}",
                console::few(longer.into_iter())
            ));
        }
        if changes.is_empty() {
            console::info("No spreads found.");
            return Ok(());
        }

        let words = ("Splitting", "Split", "split");
        replace(folder, &changes, self.threads.threads, words, |change| {
            let page = jobs::open(&change.sources[0])?;
            let (left, right) = spreads::split(&page, self.options.gap)?;
            let halves = if self.options.reverse {
                [right, left]
            } else {
                [left, right]
            };
            halves
                .iter()
                .zip(&change.outputs)
                .map(|(half, output)| self.options.encode(half, output))
                .collect()
        })
    }
}

/// Makes the outputs of each change, whose contents come from `make`, and moves its sources into
/// `backup/`. Nothing is done if any of them would be in the way.
fn replace(
    folder: &Path,
    changes: &[Change],
    threads: u32,
    (doing, done, verb): (&str, &str, &str),
    make: impl Fn(&Change) -> Result<Vec<Vec<u8>>, ImageError> + Sync,
) -> color_eyre::Result<()> {
    let backup = folder.join("backup");
    check(changes, &backup)?;
    let results = jobs::run(doing, changes, threads, |change| {
        apply(change, &backup, make(change)?)
    })?;
    let failed: Vec<(PathBuf, String)> = changes
        .iter()
        .zip(results)
        .filter_map(|(change, result)| {
            let error = format!("{:#}", result.err()?);
            Some((change.sources.first()?.clone(), error))
        })
        .collect();
    let worked = changes.len() - failed.len();
    if worked > 0 {
        console::done(&format!(
            "{done} {}, the originals are in {}",
            plural(worked, "spread"),
            backup.display()
        ));
    }
    check_failed(verb, &failed, changes.len())
}

fn check(changes: &[Change], backup: &Path) -> color_eyre::Result<()> {
    // A link to nothing is in the way too.
    let taken = |path: &Path| path.symlink_metadata().is_ok();
    let mut problems = Vec::new();
    if taken(backup) && !backup.is_dir() {
        problems.push(format!("{} is not a folder", backup.display()));
    }
    let mut planned = HashSet::new();
    for change in changes {
        for output in &change.outputs {
            let name = console::file_name(output);
            if !planned.insert(name.to_lowercase()) {
                problems.push(format!("two files would both become {name}"));
            } else if taken(output) {
                problems.push(format!("{name} exists already"));
            }
        }
        for source in &change.sources {
            if taken(&backup.join(source.file_name().unwrap_or_default())) {
                let name = console::file_name(source);
                problems.push(format!("there is a {name} in backup already"));
            }
        }
    }
    ensure!(
        problems.is_empty(),
        "{}\nNothing was changed.",
        problems.join("\n")
    );
    Ok(())
}

/// Writes the outputs, then moves the sources into `backup`. After an error the folder is as it
/// was, unless a source cannot be moved back.
fn apply(change: &Change, backup: &Path, data: Vec<Vec<u8>>) -> color_eyre::Result<()> {
    let mut made = Vec::new();
    let mut moved = Vec::new();
    let result = (|| -> color_eyre::Result<()> {
        for (output, data) in change.outputs.iter().zip(data) {
            let cannot = || format!("cannot write {}", output.display());
            // This never replaces a file, and the file system knows which names are the same.
            File::create_new(output).wrap_err_with(cannot)?;
            made.push(output);
            write_bytes(output, &data).wrap_err_with(cannot)?;
        }
        fs::create_dir_all(backup)
            .wrap_err_with(|| format!("cannot make the folder {}", backup.display()))?;
        for source in &change.sources {
            let to = backup.join(source.file_name().unwrap_or_default());
            rename_no_replace(source, &to)
                .wrap_err_with(|| format!("cannot move {} to backup", source.display()))?;
            moved.push((source, to));
        }
        Ok(())
    })();
    let Err(error) = result else { return Ok(()) };

    moved.retain(|(from, to)| rename_no_replace(to, from).is_err());
    // The new files are only deleted once every original is back.
    if moved.is_empty() {
        for output in made {
            if let Err(left) = fs::remove_file(output) {
                console::warn(&format!("cannot delete {}: {left}", output.display()));
            }
        }
    } else {
        let stuck: Vec<String> = moved
            .iter()
            .map(|(_, to)| to.display().to_string())
            .collect();
        let kept: Vec<String> = made.iter().map(|path| path.display().to_string()).collect();
        console::error(&format!(
            "{error:#}\nThese originals could not be moved back: {}\nThe new files are kept: {}",
            stuck.join(", "),
            kept.join(", ")
        ));
    }
    Err(error)
}

impl Detect {
    fn run(self) -> color_eyre::Result<()> {
        let source = open_source(&self.folder.path)?;
        let images = source.images();
        let mut unnamed = Vec::new();
        let mut pages: BTreeMap<u32, Vec<&nmanga_core::archive::Image>> = BTreeMap::new();
        for image in images.iter() {
            match parse_page_name(&image.stem) {
                Some(page) if page.last.is_none() => {
                    pages.entry(page.first).or_default().push(image);
                }
                Some(_) => {}
                None => unnamed.push(image.file_name.clone()),
            }
        }
        if !unnamed.is_empty() {
            console::warn(&format!(
                "there is no page number in the name of {}",
                console::few(unnamed.into_iter())
            ));
        }
        let mut work = Vec::new();
        for (number, images) in pages {
            match images.as_slice() {
                &[image] => work.push((number, image)),
                images => console::warn(&format!(
                    "page {number} has more than one image, so none of them is used: {}",
                    console::few(images.iter().map(|image| image.file_name.clone()))
                )),
            }
        }
        if work.len() < 2 {
            console::warn("there are fewer than two pages, so there is nothing to detect");
            if self.json {
                writeln!(stdout(), "[]")?;
            }
            return Ok(());
        }

        let source = Mutex::new(source);
        let features = jobs::run("Reading", &work, self.threads.threads, |(_, image)| {
            Ok::<_, color_eyre::Report>(spreads::features(&open_from_source(&source, image)?))
        })?;
        let mut entries = Vec::new();
        let mut failed = Vec::new();
        for (&(number, image), result) in work.iter().zip(features) {
            match result.and_then(|res| res.map_err(Into::into)) {
                Ok(features) => entries.push(PageFeatures {
                    number: number.into(),
                    features: Some(features),
                }),
                Err(error) => failed.push((PathBuf::from(&image.file_name), error.to_string())),
            }
        }
        let options = DetectOptions {
            rtl: self.reverse,
            ..DetectOptions::default()
        };
        let found = spreads::detect_from_features(&entries, &options)
            .wrap_err("cannot detect the spreads")?;

        let pairs = found.iter().map(|spread| (spread.left, spread.right));
        if self.json {
            let pairs: Vec<String> = pairs.map(|(a, b)| format!("[{a}, {b}]")).collect();
            writeln!(stdout(), "[{}]", pairs.join(", "))?;
        } else if found.is_empty() {
            console::info("No spreads detected.");
        } else {
            let rows: Vec<Vec<Cell>> = found
                .iter()
                .map(|spread| {
                    let mut row = vec![format!("p{:03}-p{:03}", spread.left, spread.right).into()];
                    if let Some(score) = &spread.score {
                        row.push(score.reason.to_string().into());
                        row.push(format!("{:.2}", score.seam_ratio).into());
                    }
                    row
                })
                .collect();
            let title = format!("Detected {}:", plural(found.len(), "spread"));
            console::table(&title, &["pages", "reason", "seam"], &rows);
            let spreads: String = pairs.map(|(a, b)| format!(" -s {a}-{b}")).collect();
            let reverse = if self.reverse { " -r" } else { "" };
            console::info(&format!(
                "Join them with: nmanga spreads join{spreads}{reverse}"
            ));
        }
        check_failed("read", &failed, work.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_move_is_undone() {
        let folder = tempfile::TempDir::new().unwrap();
        let path = |name: &str| folder.path().join(name);
        fs::write(path("p001.png"), "one").unwrap();
        // The second source is not there, so its move fails after the first one has worked.
        let change = Change {
            sources: vec![path("p001.png"), path("p002.png")],
            outputs: vec![path("p001-002.png")],
        };
        assert!(apply(&change, &path("backup"), vec![b"joined".to_vec()]).is_err());
        assert_eq!(fs::read_to_string(path("p001.png")).unwrap(), "one");
        assert!(!path("p001-002.png").exists());

        // An output that is there already is neither replaced nor deleted.
        fs::write(path("p001-002.png"), "old").unwrap();
        assert!(apply(&change, &path("backup"), vec![b"joined".to_vec()]).is_err());
        assert_eq!(fs::read_to_string(path("p001-002.png")).unwrap(), "old");
    }
}
