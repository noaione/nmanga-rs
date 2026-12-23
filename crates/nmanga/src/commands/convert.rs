//! The commands that make a new file of each image: `jpegify`, `jxlify`, `rescale`, `rescale2`,
//! `imops chop`, `imops deblur`, `forcegray` and `mixmatch`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::available_parallelism;

use clap::builder::PossibleValuesParser;
use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr, bail, ensure};
use nmanga_core::export::write_bytes;
use nmanga_core::rename::rename_no_replace;
use nmanga_core::times::set_file_times;
use nmanga_image::codec::{self, Image, ImageError, JxlTarget};
use nmanga_image::deblur::{MAX_ITERATIONS, Method, Params, deblur};
use nmanga_image::resize::{KERNELS, ResizeTarget, resize};

use super::{Failure, folders, images_in, plural, warn_failed};
use crate::options::{
    FolderArg, ForceArg, OutputFolderArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg,
    ThreadsArg, existing_folder, one_of,
};
use crate::{UsageError, console, jobs};

#[derive(Debug, Args)]
pub struct Jpegify {
    #[command(flatten)]
    folder: FolderArg,
    /// Quality of the output JPEG images
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=100",
        value_parser = clap::value_parser!(u8).range(1..=100),
        allow_negative_numbers = true,
        default_value_t = 98
    )]
    quality: u8,
    /// Search the progressive scan scripts and keep the smallest output, slower to encode
    #[arg(long, alias = "ps")]
    progressive_search: bool,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Jxlify {
    #[command(flatten)]
    folder: FolderArg,
    /// Quality of the output JXL images, instead of a distance
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=100",
        value_parser = clap::value_parser!(u8).range(1..=100),
        allow_negative_numbers = true,
        conflicts_with = "distance"
    )]
    quality: Option<u8>,
    /// Target visual distance in JND units. 1.0 is visually lossless, 0.0 encodes losslessly
    #[arg(
        short,
        long,
        value_name = "FLOAT RANGE 0.0<=x<=25.0",
        value_parser = distance,
        allow_negative_numbers = true,
        default_value = "1.0"
    )]
    distance: f32,
    /// Higher values allow more computation, generally achieving smaller output at same quality
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 1<=x<=10",
        value_parser = clap::value_parser!(u8).range(1..=10),
        allow_negative_numbers = true,
        default_value_t = 9
    )]
    effort: u8,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Rescale {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    /// Rescaling kernel to use
    #[arg(short, long, value_parser = PossibleValuesParser::new(KERNELS))]
    kernel: String,
    #[command(flatten)]
    size: SizeArgs,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Rescale2 {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    /// Rescaling kernel for color pages
    #[arg(long, alias = "ck", value_parser = PossibleValuesParser::new(KERNELS))]
    color_kernel: String,
    /// Rescaling kernel for gray pages, also when they are stored in color
    #[arg(long, alias = "gk", value_parser = PossibleValuesParser::new(KERNELS))]
    gray_kernel: String,
    #[command(flatten)]
    size: SizeArgs,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
struct SizeArgs {
    /// Scaling factor to rescale images by, for example 2 for 2x upscaling
    #[arg(long, alias = "fr", value_name = "FLOAT", value_parser = factor, allow_negative_numbers = true)]
    factor: Option<f64>,
    /// Target width to resize images to
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true
    )]
    width: Option<u32>,
    /// Target height to resize images to
    #[arg(
        long,
        alias = "ht",
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true
    )]
    height: Option<u32>,
    /// How the new size is found
    #[arg(
        short,
        long,
        default_value = "fit",
        // The Python version has them as `Fit` and so on.
        ignore_case = true,
        value_parser = one_of([
            ("exact", Mode::Exact),
            ("height", Mode::Height),
            ("width", Mode::Width),
            ("fit", Mode::Fit),
            ("multiply", Mode::Multiply),
        ])
    )]
    mode: Mode,
}

#[derive(Debug, Clone, Copy)]
enum Mode {
    Exact,
    Height,
    Width,
    Fit,
    Multiply,
}

#[derive(Debug, Subcommand)]
pub enum Imops {
    /// Chop/crop images in a directory
    Chop(Chop),
    /// Deblur/sharpen images in a directory
    Deblur(Deblur),
}

#[derive(Debug, Args)]
pub struct Chop {
    #[command(flatten)]
    folder: FolderArg,
    /// How many pixels to cut off the top
    #[arg(
        long,
        alias = "tp",
        value_name = "INTEGER RANGE x>=0",
        default_value_t = 0
    )]
    top: u32,
    /// How many pixels to cut off the bottom
    #[arg(
        long,
        alias = "bm",
        value_name = "INTEGER RANGE x>=0",
        default_value_t = 0
    )]
    bottom: u32,
    /// How many pixels to cut off the left side
    #[arg(
        long,
        alias = "lt",
        value_name = "INTEGER RANGE x>=0",
        default_value_t = 0
    )]
    left: u32,
    /// How many pixels to cut off the right side
    #[arg(
        long,
        alias = "rt",
        value_name = "INTEGER RANGE x>=0",
        default_value_t = 0
    )]
    right: u32,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Deblur {
    #[command(flatten)]
    folder: FolderArg,
    /// `deconv` is a deconvolution pass, `edge` is an edge-masked unsharp mask
    #[arg(
        long,
        alias = "dm",
        default_value = "deconv",
        ignore_case = true,
        value_parser = one_of([("deconv", Method::Deconvolution), ("edge", Method::EdgeSharpen)])
    )]
    method: Method,
    /// The Gaussian blur radius in pixels, higher values target coarser softness, lower values
    /// target fine lines
    #[arg(
        long,
        alias = "ra",
        value_name = "FLOAT RANGE 0.1<=x<=10.0",
        value_parser = within(0.1, 10.0),
        allow_negative_numbers = true,
        default_value = "0.8"
    )]
    radius: f32,
    /// How much of the correction is applied, higher values sharpen harder, lower values stay
    /// closer to the original (default is 0.65 for deconv and 0.85 for edge)
    #[arg(
        short,
        long,
        value_name = "FLOAT RANGE 0.0<=x<=5.0",
        value_parser = within(0.0, 5.0),
        allow_negative_numbers = true
    )]
    strength: Option<f32>,
    /// The number of refinement passes of the deconv method, higher values recover more detail
    /// and take longer, the edge method ignores this
    #[arg(
        long,
        alias = "it",
        value_name = "INTEGER RANGE 0<=x<=64",
        value_parser = clap::value_parser!(u32).range(0..=i64::from(MAX_ITERATIONS)),
        allow_negative_numbers = true,
        default_value_t = 6
    )]
    iterations: u32,
    /// The edge threshold in 8-bit gray levels, higher values only sharpen stronger edges, lower
    /// values also touch faint edges and fine texture
    #[arg(
        long,
        alias = "et",
        value_name = "FLOAT RANGE 0.0<=x<=255.0",
        value_parser = within(0.0, 255.0),
        allow_negative_numbers = true,
        default_value = "2.0"
    )]
    threshold: f32,
    /// How far the result may exceed the local extremes in 8-bit steps, higher values look
    /// crisper but ring more
    #[arg(
        long,
        alias = "ov",
        value_name = "FLOAT RANGE 0.0<=x<=255.0",
        value_parser = within(0.0, 255.0),
        allow_negative_numbers = true,
        default_value = "0.0"
    )]
    overshoot: f32,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Forcegray {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    output: OutputFolderArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct Mixmatch {
    #[arg(value_name = "DIR_A", value_parser = existing_folder())]
    dir_a: PathBuf,
    #[arg(value_name = "DIR_B", value_parser = existing_folder())]
    dir_b: PathBuf,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
}

fn distance(text: &str) -> Result<f32, &'static str> {
    text.parse()
        .ok()
        .filter(|distance| (0.0..=25.0).contains(distance))
        .ok_or("not a number from 0 to 25")
}

/// A number from `low` to `high`.
fn within(low: f32, high: f32) -> impl Fn(&str) -> Result<f32, String> + Clone {
    move |text| {
        text.parse()
            .ok()
            .filter(|number| (low..=high).contains(number))
            .ok_or_else(|| format!("not a number from {low} to {high}"))
    }
}

fn factor(text: &str) -> Result<f64, &'static str> {
    text.parse()
        .ok()
        .filter(|factor: &f64| factor.is_finite() && *factor > 0.0)
        .ok_or("not a number above 0")
}

impl SizeArgs {
    fn target(&self) -> Result<ResizeTarget, UsageError> {
        let target = match (self.mode, self.width, self.height, self.factor) {
            (Mode::Exact, Some(width), Some(height), _) => ResizeTarget::Exact { width, height },
            (Mode::Fit, Some(width), Some(height), _) => ResizeTarget::Fit { width, height },
            (Mode::Width, Some(width), _, _) => ResizeTarget::Width(width),
            (Mode::Height, _, Some(height), _) => ResizeTarget::Height(height),
            (Mode::Multiply, _, _, Some(factor)) => ResizeTarget::Multiply(factor),
            _ => {
                return Err(UsageError(
                    match self.mode {
                        Mode::Exact => "`--mode exact` needs `--width` and `--height`",
                        Mode::Fit => {
                            "`--mode fit` needs `--width` and `--height`\n\
                             It is the default. For one of them there are `--mode width` and \
                             `--mode height`, and for `--factor` there is `--mode multiply`."
                        }
                        Mode::Width => "`--mode width` needs `--width`",
                        Mode::Height => "`--mode height` needs `--height`",
                        Mode::Multiply => "`--mode multiply` needs `--factor`",
                    }
                    .into(),
                ));
            }
        };
        Ok(target)
    }
}

impl Jpegify {
    pub fn run(self) -> color_eyre::Result<()> {
        let conversion = Conversion {
            folder: &self.folder.path,
            recursive: self.recursive.recursive,
            output: &self.output.output,
            force: self.force.force,
            threads: self.threads.threads,
            extension: "jpg",
            words: ("Converting", "Converted", "convert"),
        };
        conversion.run(|image, _| {
            codec::encode_jpeg(&codec::open(image)?, self.quality, self.progressive_search)
        })
    }
}

impl Jxlify {
    pub fn run(self) -> color_eyre::Result<()> {
        let target = match self.quality {
            Some(quality) => JxlTarget::Quality(quality),
            None => JxlTarget::Distance(self.distance),
        };
        let conversion = Conversion {
            folder: &self.folder.path,
            recursive: self.recursive.recursive,
            output: &self.output.output,
            force: self.force.force,
            threads: self.threads.threads,
            extension: "jxl",
            words: ("Converting", "Converted", "convert"),
        };
        conversion.run(|image, threads| {
            codec::encode_jxl(&codec::open(image)?, target, self.effort, threads)
        })
    }
}

impl Rescale {
    pub fn run(self) -> color_eyre::Result<()> {
        let target = self.size.target()?;
        rescale(
            &self.folder,
            &self.output,
            &self.recursive,
            &self.threads,
            &self.force,
            |image| resize(image, target, &self.kernel),
        )
    }
}

impl Rescale2 {
    pub fn run(self) -> color_eyre::Result<()> {
        let target = self.size.target()?;
        rescale(
            &self.folder,
            &self.output,
            &self.recursive,
            &self.threads,
            &self.force,
            |image| {
                let gray = codec::looks_gray(image)?;
                let kernel = if gray {
                    &self.gray_kernel
                } else {
                    &self.color_kernel
                };
                resize(image, target, kernel)
            },
        )
    }
}

fn rescale(
    folder: &FolderArg,
    output: &RequiredOutputFolderArg,
    recursive: &RecursiveArg,
    threads: &ThreadsArg,
    force: &ForceArg,
    resize: impl Fn(&Image) -> Result<Image, ImageError> + Sync,
) -> color_eyre::Result<()> {
    let conversion = Conversion {
        folder: &folder.path,
        recursive: recursive.recursive,
        output: &output.output,
        force: force.force,
        threads: threads.threads,
        extension: "png",
        words: ("Rescaling", "Rescaled", "rescale"),
    };
    conversion.run(|image, _| codec::encode_png(&resize(&codec::open(image)?)?))
}

impl Imops {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Chop(command) => command.run(),
            Self::Deblur(command) => command.run(),
        }
    }
}

impl Chop {
    fn run(self) -> color_eyre::Result<()> {
        let Self {
            top,
            bottom,
            left,
            right,
            ..
        } = self;
        if [top, bottom, left, right] == [0; 4] {
            console::warn(
                "nothing to chop, give `--top`, `--bottom`, `--left` or `--right` a number of pixels",
            );
            return Ok(());
        }
        let conversion = Conversion {
            folder: &self.folder.path,
            recursive: self.recursive.recursive,
            output: &self.output.output,
            force: self.force.force,
            threads: self.threads.threads,
            extension: "png",
            words: ("Chopping", "Chopped", "chop"),
        };
        conversion.run(|image, _| {
            codec::encode_png(&codec::chop(
                &codec::open(image)?,
                left,
                top,
                right,
                bottom,
            )?)
        })
    }
}

impl Deblur {
    fn run(self) -> color_eyre::Result<()> {
        let params = Params {
            method: self.method,
            radius: self.radius,
            strength: self.strength.unwrap_or(self.method.default_strength()),
            iterations: self.iterations,
            threshold: self.threshold,
            overshoot: self.overshoot,
        };
        let conversion = Conversion {
            folder: &self.folder.path,
            recursive: self.recursive.recursive,
            output: &self.output.output,
            force: self.force.force,
            threads: self.threads.threads,
            extension: "png",
            words: ("Deblurring", "Deblurred", "deblur"),
        };
        conversion.run(|image, _| codec::encode_png(&deblur(&codec::open(image)?, &params)?))
    }
}

impl Forcegray {
    pub fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        let threads = self.threads.threads;
        let to_gray = |image: &Path| codec::encode_png(&codec::to_gray(&codec::open(image)?)?);
        if let Some(output) = &self.output.output
            && !same_folder(folder, output)
        {
            let conversion = Conversion {
                folder,
                recursive: false,
                output,
                force: true,
                threads,
                extension: "png",
                words: ("Converting", "Converted", "convert"),
            };
            return conversion.run(|image, _| to_gray(image));
        }

        let images = images_in(folder)?;
        let mut planned = plan(&images, folder, "png")?;
        // Without this a second run would move the gray images over the originals.
        planned.retain(|(from, to)| from != to || !is_gray_png(from));
        if images.is_empty() {
            return Ok(());
        }
        if planned.is_empty() {
            console::done("Every image is gray already");
            return Ok(());
        }
        let backup = folder.join("backup");
        fs::create_dir_all(&backup)
            .wrap_err_with(|| format!("cannot make the folder {}", backup.display()))?;
        let results = jobs::run("Converting", &planned, threads, |(from, to)| {
            let data = to_gray(from)?;
            let kept = backup.join(from.file_name().unwrap_or_default());
            rename_no_replace(from, &kept).wrap_err("cannot move the original into `backup`")?;
            write_bytes(to, &data).or_else(|error| {
                rename_no_replace(&kept, from)?;
                Err(error)
            })?;
            Ok(())
        });
        console::info(&format!("The originals are in {}", backup.display()));
        summarize(&planned, results, ("Converted", "convert"))
    }
}

fn is_gray_png(path: &Path) -> bool {
    codec::open(path).is_ok_and(|image| image.mode() == "L")
}

pub(super) fn same_folder(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

impl Mixmatch {
    pub fn run(self) -> color_eyre::Result<()> {
        let output = &self.output.output;
        let (first, second) = (images_in(&self.dir_a)?, images_in(&self.dir_b)?);
        let mut others: HashMap<_, _> = second
            .iter()
            .map(|image| (image.file_stem(), image))
            .collect();
        let mut pairs = Vec::new();
        let mut alone = Vec::new();
        for image in &first {
            match others.remove(&image.file_stem()) {
                Some(other) => pairs.push((image, other)),
                None => alone.push(image),
            }
        }
        alone.extend(
            second
                .iter()
                .filter(|image| others.contains_key(&image.file_stem())),
        );
        if !alone.is_empty() {
            console::warn(&format!(
                "{} left out, as the other folder has none of that name: {}",
                plural(alone.len(), "image"),
                console::few(alone.iter().map(|image| console::file_name(image)))
            ));
        }
        ensure!(
            !pairs.is_empty(),
            "no image has the same name in {} and {}\nNothing was copied.",
            self.dir_a.display(),
            self.dir_b.display()
        );
        fs::create_dir_all(output)
            .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;

        let progress = console::progress("Comparing", Some(pairs.len() as u64));
        let (mut from_first, mut from_second, mut existing) = (0, 0, Vec::new());
        for (a, b) in pairs {
            let failed = |path: &Path| format!("cannot read {}", path.display());
            let size_a = fs::metadata(a).wrap_err_with(|| failed(a))?.len();
            let size_b = fs::metadata(b).wrap_err_with(|| failed(b))?.len();
            let (chosen, count) = if size_a <= size_b {
                (a, &mut from_first)
            } else {
                (b, &mut from_second)
            };
            let target = output.join(chosen.file_name().unwrap_or_default());
            if target.exists() {
                existing.push(target);
            } else {
                copy(chosen, &target).wrap_err_with(|| {
                    format!("cannot copy {} to {}", chosen.display(), target.display())
                })?;
                *count += 1;
            }
            progress.inc();
        }
        drop(progress);
        warn_existing(&existing, "");
        console::done(&format!(
            "Copied {}, {from_first} from {} and {from_second} from {}",
            plural(from_first + from_second, "image"),
            console::file_name(&self.dir_a),
            console::file_name(&self.dir_b)
        ));
        Ok(())
    }
}

/// Copies a file with its times. The copy is either complete or not there.
pub(super) fn copy(from: &Path, to: &Path) -> color_eyre::Result<()> {
    write_bytes(to, &fs::read(from)?)?;
    set_file_times(to, fs::metadata(from)?.modified()?)?;
    Ok(())
}

pub(super) fn warn_existing(existing: &[PathBuf], hint: &str) {
    if !existing.is_empty() {
        console::skipped(&format!(
            "Skipped {} that exist already{hint}: {}",
            plural(existing.len(), "image"),
            console::few(existing.iter().map(|path| console::file_name(path)))
        ));
    }
}

/// Calls `work` with the folder and `output`, or for each folder in it with one of the same name in
/// `output`. The others are still done after an error.
pub(super) fn each_folder(
    folder: &Path,
    output: &Path,
    recursive: bool,
    work: impl Fn(&Path, &Path) -> color_eyre::Result<()>,
) -> color_eyre::Result<()> {
    let mut result = Ok(());
    for folder in folders(folder, recursive, Some(output))? {
        let output = match folder.file_name().filter(|_| recursive) {
            Some(name) => output.join(name),
            None => output.to_path_buf(),
        };
        ensure!(
            !same_folder(&folder, &output),
            UsageError("the output folder is the folder the images are in".into())
        );
        if recursive {
            console::info(&format!("Processing {}", console::file_name(&folder)));
        }
        fs::create_dir_all(&output)
            .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
        result = work(&folder, &output).and(result);
    }
    result
}

/// Writes what `change` makes of each image to its destination. If that is `None`, the image is
/// copied there under its own name. Those that exist in either form are left out.
///
/// The results say whether an image was changed.
pub(super) fn change_or_copy<T: Sync>(
    label: &str,
    mut work: Vec<(PathBuf, PathBuf, T)>,
    threads: u32,
    change: impl Fn(&Path, &T) -> Result<Option<Vec<u8>>, ImageError> + Sync,
) -> Vec<(PathBuf, T, color_eyre::Result<bool>)> {
    let own_name = |from: &Path, to: &Path| to.with_file_name(from.file_name().unwrap_or_default());
    let existing: Vec<PathBuf> = work
        .extract_if(.., |(from, to, _)| {
            to.exists() || own_name(from, to).exists()
        })
        .map(|(_, to, _)| to)
        .collect();
    warn_existing(&existing, "");
    let results = jobs::run(label, &work, threads, |(from, to, extra)| {
        if let Some(data) = change(from, extra)? {
            write_bytes(to, &data).wrap_err_with(|| format!("cannot write {}", to.display()))?;
            return Ok(true);
        }
        let to = own_name(from, to);
        copy(from, &to).wrap_err_with(|| format!("cannot copy to {}", to.display()))?;
        Ok(false)
    });
    work.into_iter()
        .zip(results)
        .map(|((from, _, extra), result)| (from, extra, result))
        .collect()
}

/// Turns the images of a folder into files of another folder.
pub(super) struct Conversion<'a> {
    pub folder: &'a Path,
    /// Whether to do each folder in `folder` instead, into a folder of the same name.
    pub recursive: bool,
    pub output: &'a Path,
    pub force: bool,
    pub threads: u32,
    pub extension: &'static str,
    /// Such as `Chopping`, `Chopped` and `chop`.
    pub words: (&'static str, &'static str, &'static str),
}

/// A folder, where its new files go, and each image with its new file.
type Plan = (PathBuf, PathBuf, Vec<(PathBuf, PathBuf)>);

impl Conversion<'_> {
    /// `convert` gets an image and how many threads it may use, and gives the new file.
    fn run<E: Into<Report>>(
        &self,
        convert: impl Fn(&Path, usize) -> Result<Vec<u8>, E> + Sync,
    ) -> color_eyre::Result<()> {
        self.run_plans(self.plans()?, convert)
    }

    /// What there is to do, without what exists already unless `force` is set. Nothing is changed.
    pub(super) fn plans(&self) -> color_eyre::Result<Vec<Plan>> {
        let mut plans = Vec::new();
        for folder in folders(self.folder, self.recursive, Some(self.output))? {
            let output = match folder.file_name().filter(|_| self.recursive) {
                Some(name) => self.output.join(name),
                None => self.output.to_path_buf(),
            };
            let mut planned = plan(&images_in(&folder)?, &output, self.extension)?;
            if !self.force {
                let existing: Vec<_> = planned
                    .extract_if(.., |(_, to)| to.exists())
                    .map(|(_, to)| to)
                    .collect();
                let place = if self.recursive {
                    format!(" in {}", console::file_name(&output))
                } else {
                    String::new()
                };
                warn_existing(&existing, &format!("{place}, `-f` replaces them"));
            }
            if !planned.is_empty() {
                plans.push((folder, output, planned));
            }
        }
        Ok(plans)
    }

    pub(super) fn run_plans<E: Into<Report>>(
        &self,
        plans: Vec<Plan>,
        convert: impl Fn(&Path, usize) -> Result<Vec<u8>, E> + Sync,
    ) -> color_eyre::Result<()> {
        let (label, done, verb) = self.words;
        let mut result = Ok(());
        for (folder, output, planned) in plans {
            if self.recursive {
                console::info(&format!("Processing {}", console::file_name(&folder)));
            }
            fs::create_dir_all(&output)
                .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
            let at_once = planned.len().min(self.threads as usize).max(1);
            let cores = available_parallelism().map_or(1, |cores| cores.get());
            let share = (cores / at_once).max(1);
            let results = jobs::run(label, &planned, self.threads, |(from, to)| {
                write_bytes(to, &convert(from, share).map_err(Into::into)?)
                    .wrap_err_with(|| format!("cannot write {}", to.display()))
            });
            // The other folders are still done.
            result = summarize(&planned, results, (done, verb)).and(result);
        }
        result
    }
}

/// Where each image goes. Two that would become one file are refused.
pub(super) fn plan(
    images: &[PathBuf],
    output: &Path,
    extension: &str,
) -> color_eyre::Result<Vec<(PathBuf, PathBuf)>> {
    let mut taken = HashMap::new();
    let mut planned = Vec::new();
    for image in images {
        let mut name = image.file_stem().unwrap_or_default().to_owned();
        name.push(".");
        name.push(extension);
        // Some file systems take `A.png` and `a.png` for one file.
        if let Some(other) = taken.insert(name.to_string_lossy().to_lowercase(), image) {
            bail!(
                "{} and {} would both become {}\nNothing was changed.",
                other.display(),
                console::file_name(image),
                name.display()
            );
        }
        planned.push((image.clone(), output.join(name)));
    }
    Ok(planned)
}

/// Says how it went, and fails if an image did.
fn summarize(
    planned: &[(PathBuf, PathBuf)],
    results: Vec<color_eyre::Result<()>>,
    (done, verb): (&str, &str),
) -> color_eyre::Result<()> {
    let failed: Vec<Failure> = planned
        .iter()
        .zip(results)
        .filter_map(|((from, _), result)| Some((from.as_path(), format!("{:#}", result.err()?))))
        .collect();
    let worked = planned.len() - failed.len();
    if worked > 0 {
        console::done(&format!("{done} {}", plural(worked, "image")));
    }
    warn_failed(verb, &failed);
    ensure!(
        failed.is_empty(),
        "could not {verb} {} of {}",
        failed.len(),
        plural(planned.len(), "image")
    );
    Ok(())
}
