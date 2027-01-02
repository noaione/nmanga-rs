//! The commands that make a new file of each image: `jpegify`, `jxlify`, `rescale`, `rescale2`,
//! `imops chop`, `imops deblur`, `forcegray` and `mixmatch`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use clap::builder::PossibleValuesParser;
use clap::{Args, Subcommand};
use color_eyre::eyre::{Report, WrapErr, bail, ensure};
use nmanga_core::export::{copy_file, write_bytes};
use nmanga_core::rename::rename_no_replace;
use nmanga_image::codec::{self, Image, ImageError, JxlTarget};
use nmanga_image::deblur::{MAX_ITERATIONS, Method, Params, deblur};
use nmanga_image::resize::{KERNELS, Mode, ResizeTarget, resize};
use nmanga_image::threads::share_of;

use super::{Failure, images_in, open_source, output_for, plural, unpacked, volumes, warn_failed};
use crate::options::{
    ForceArg, OutputFolderArg, PathOrArchiveArg, RecursiveArg, RequiredOutputFolderArg,
    ShortThreadsArg, ThreadsArg, existing_path, one_of,
};
use crate::{UsageError, console, jobs};

#[derive(Debug, Args)]
pub struct Jpegify {
    #[command(flatten)]
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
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
    folder: PathOrArchiveArg,
    #[command(flatten)]
    output: OutputFolderArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct Mixmatch {
    #[arg(value_name = "DIR_A", value_parser = existing_path())]
    dir_a: PathBuf,
    #[arg(value_name = "DIR_B", value_parser = existing_path())]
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
        let target = self.mode.target(self.width, self.height, self.factor);
        target.ok_or_else(|| {
            let needs = match self.mode {
                Mode::Exact => "`--mode exact` needs `--width` and `--height`",
                Mode::Fit => {
                    "`--mode fit` needs `--width` and `--height`\n\
                     It is the default. For one of them there are `--mode width` and \
                     `--mode height`, and for `--factor` there is `--mode multiply`."
                }
                Mode::Width => "`--mode width` needs `--width`",
                Mode::Height => "`--mode height` needs `--height`",
                Mode::Multiply => "`--mode multiply` needs `--factor`",
            };
            UsageError(needs.into())
        })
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
            codec::encode_jpeg(&jobs::open(image)?, self.quality, self.progressive_search)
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
            codec::encode_jxl(&jobs::open(image)?, target, self.effort, threads)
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
    folder: &PathOrArchiveArg,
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
    conversion.run(|image, _| codec::encode_png(&resize(&jobs::open(image)?)?))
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
            codec::encode_png(&codec::chop(&jobs::open(image)?, left, top, right, bottom)?)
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
        conversion.run(|image, _| codec::encode_png(&deblur(&jobs::open(image)?, &params)?))
    }
}

impl Forcegray {
    pub fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        let threads = self.threads.threads;
        let to_gray = |image: &Path| codec::encode_png(&codec::to_gray(&jobs::open(image)?)?);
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

        ensure!(
            folder.is_dir(),
            UsageError(
                "give `-o` to convert an archive, as only a folder can be changed in place".into()
            )
        );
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
        })?;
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
        let (mut source_a, mut source_b) = (open_source(&self.dir_a)?, open_source(&self.dir_b)?);
        let (first, second) = (source_a.images(), source_b.images());
        if first.is_empty() {
            console::warn(&format!("there are no images in {}", self.dir_a.display()));
        }
        if second.is_empty() {
            console::warn(&format!("there are no images in {}", self.dir_b.display()));
        }
        let mut others: HashMap<_, _> = second
            .iter()
            .map(|image| (image.stem.as_str(), image))
            .collect();
        let mut pairs = Vec::new();
        let mut alone = Vec::new();
        for image in first.iter() {
            match others.remove(image.stem.as_str()) {
                Some(other) => pairs.push((image, other)),
                None => alone.push(image),
            }
        }
        alone.extend(
            second
                .iter()
                .filter(|image| others.contains_key(image.stem.as_str())),
        );
        if !alone.is_empty() {
            console::warn(&format!(
                "{} left out, as the other folder has none of that name: {}",
                plural(alone.len(), "image"),
                console::few(alone.iter().map(|image| image.file_name.clone()))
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
            let (chosen, source, count) = if a.size <= b.size {
                (a, &mut source_a, &mut from_first)
            } else {
                (b, &mut source_b, &mut from_second)
            };
            let target = output.join(&chosen.file_name);
            if target.exists() {
                existing.push(target);
            } else if let Some(path) = &chosen.path {
                copy_file(path, &target).wrap_err_with(|| {
                    format!("cannot copy {} to {}", path.display(), target.display())
                })?;
                *count += 1;
            } else {
                let data = source.read(chosen)?;
                write_bytes(&target, &data)
                    .wrap_err_with(|| format!("cannot write {}", target.display()))?;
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

pub(super) fn warn_existing(existing: &[PathBuf], hint: &str) {
    if !existing.is_empty() {
        console::skipped(&format!(
            "Skipped {} that exist already{hint}: {}",
            plural(existing.len(), "image"),
            console::few(existing.iter().map(|path| console::file_name(path)))
        ));
    }
}

/// Calls `work` with the folder and `output`, or for each volume in it with a folder of the same name in
/// `output`. The others are still done after an error.
pub(super) fn each_folder(
    folder: &Path,
    output: &Path,
    recursive: bool,
    work: impl Fn(&Path, &Path) -> color_eyre::Result<()>,
) -> color_eyre::Result<()> {
    let mut result = Ok(());
    for volume in volumes(folder, recursive, Some(output), false)? {
        let output = output_for(&volume, output, recursive);
        ensure!(
            !same_folder(&volume, &output),
            UsageError("the output folder is the folder the images are in".into())
        );
        if recursive {
            console::info(&format!("Processing {}", console::file_name(&volume)));
        }
        let done = unpacked(&volume).and_then(|(folder, _temp)| {
            fs::create_dir_all(&output)
                .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
            work(&folder, &output)
        });
        if matches!(&done, Err(error) if error.is::<console::Interrupted>()) {
            return done;
        }
        result = done.and(result);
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
) -> color_eyre::Result<Vec<(PathBuf, T, color_eyre::Result<bool>)>> {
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
        copy_file(from, &to).wrap_err_with(|| format!("cannot copy to {}", to.display()))?;
        Ok(false)
    })?;
    Ok(work
        .into_iter()
        .zip(results)
        .map(|((from, _, extra), result)| (from, extra, result))
        .collect())
}

/// Turns the images of a folder into files of another folder.
pub(super) struct Conversion<'a> {
    pub folder: &'a Path,
    /// Whether to do each volume in `folder` instead, into a folder of the same name.
    pub recursive: bool,
    pub output: &'a Path,
    pub force: bool,
    pub threads: u32,
    pub extension: &'static str,
    /// Such as `Chopping`, `Chopped` and `chop`.
    pub words: (&'static str, &'static str, &'static str),
}

/// A folder or an archive, where its new files go, and each image with its new file.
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
        for volume in volumes(self.folder, self.recursive, Some(self.output), false)? {
            let output = output_for(&volume, self.output, self.recursive);
            let mut planned = plan(&images_in(&volume)?, &output, self.extension)?;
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
                plans.push((volume, output, planned));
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
        for (volume, output, planned) in plans {
            if self.recursive {
                console::info(&format!("Processing {}", console::file_name(&volume)));
            }
            let (folder, _temp) = match unpacked(&volume) {
                Ok(unpacked) => unpacked,
                Err(error) if error.is::<console::Interrupted>() => return Err(error),
                Err(error) => {
                    result = Err(error);
                    continue;
                }
            };
            fs::create_dir_all(&output)
                .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
            let at_once = planned.len().min(self.threads as usize).max(1);
            let share = share_of(at_once);
            let results = jobs::run(label, &planned, self.threads, |(from, to)| {
                let from = folder.join(from.file_name().unwrap_or_default());
                write_bytes(to, &convert(&from, share).map_err(Into::into)?)
                    .wrap_err_with(|| format!("cannot write {}", to.display()))
            })?;
            // The other volumes are still done.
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
