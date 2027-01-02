//! The `lookup` commands, from `cli/lookup.py`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use clap::{Args, Subcommand};
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::archive::{Image as ArchiveImage, Source, collect_all_comics};
use nmanga_core::export::{copy_file, write_bytes};
use nmanga_image::codec;
use nmanga_image::quality::{self, AvifEncoder, Tune};

use super::colorama::Colorama;
use super::convert::{same_folder, warn_existing};
use super::{
    Failure, levels, open_from_source, open_source, output_for, plural, posterize,
    read_source_bytes, unsize, volumes, warn_failed,
};
use crate::console::Cell;
use crate::options::{
    ForceArg, PathOrArchiveArg, RecursiveArg, RequiredOutputFolderArg, ShortThreadsArg, one_of,
};
use crate::{UsageError, console, jobs};

#[derive(Debug, Subcommand)]
pub enum Lookup {
    /// Lookup image sizes inside a manga archive or folder
    Imagesize(Imagesize),
    /// Lookup non-L/LA images inside a folder, then split them into a separate folder
    Nongray(Nongray),
    /// Find color images inside a folder, then split them into a separate folder
    Colorama(Colorama),
    /// Lookup for broken images inside a folder
    BrokenImages(Images),
    /// Lookup the black and white of each page, and write them to a JSON file
    Peaks(levels::Peaks),
    /// Lookup how many shades each page has, and how many bits they need
    Shades(posterize::Shades),
    /// Estimate the size that upscaled images inside a folder had before
    Unsize(unsize::Unsize),
    /// Lookup the JPEG quality for a given folder
    JpegQuality(Images),
    /// Lookup the WebP quality for a given folder
    WebpQuality(Images),
    /// Lookup the AVIF quality for a given folder
    AvifQuality(AvifQuality),
}

#[derive(Debug, Args)]
pub struct Imagesize {
    #[command(flatten)]
    path: PathOrArchiveArg,
    #[command(flatten)]
    recursive: RecursiveArg,
}

#[derive(Debug, Args)]
pub struct Nongray {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    #[command(flatten)]
    pub(super) recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    #[command(flatten)]
    pub(super) force: ForceArg,
}

#[derive(Debug, Args)]
pub struct Images {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
}

#[derive(Debug, Args)]
pub struct AvifQuality {
    #[command(flatten)]
    images: Images,
    /// The encoder quality curve to invert
    #[arg(
        short,
        long,
        default_value = "libaom",
        value_parser = one_of([
            ("libaom", AvifEncoder::Libaom),
            ("maroontree", AvifEncoder::Maroontree),
        ])
    )]
    encoder: AvifEncoder,
    /// The libaom tune curve used when estimating libaom quality
    #[arg(
        long,
        default_value = "iq",
        value_parser = one_of([
            ("psnr", Tune::Psnr),
            ("ssim", Tune::Ssim),
            ("butteraugli", Tune::Butteraugli),
            ("iq", Tune::Iq),
            ("ssimulacra2", Tune::Ssimulacra2),
        ])
    )]
    tune: Tune,
}

impl Lookup {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Imagesize(command) => command.run(),
            Self::Nongray(command) => command.run(),
            Self::Colorama(command) => command.run(),
            Self::BrokenImages(images) => images.broken(),
            Self::Peaks(command) => command.run(),
            Self::Shades(command) => command.run(),
            Self::Unsize(command) => command.run(),
            Self::JpegQuality(images) => images.quality(
                "JPEG",
                &["jpg", "jpeg"],
                &["quality", "table", "distance", "color"],
                quality::jpeg,
                quality::jpeg_bytes,
            ),
            Self::WebpQuality(images) => images.quality(
                "WebP",
                &["webp"],
                &["quality", "quantizer", "segments"],
                quality::webp,
                quality::webp_bytes,
            ),
            Self::AvifQuality(command) => images_avif(command),
        }
    }
}

impl Imagesize {
    fn run(self) -> color_eyre::Result<()> {
        let path = &self.path.path;
        let comics = if self.recursive.recursive {
            ensure!(
                path.is_dir(),
                UsageError("`--recursive` is only for a folder, not for an archive".into())
            );
            collect_all_comics(path)?
        } else {
            vec![path.clone()]
        };
        ensure!(
            !comics.is_empty(),
            "there are no folders or archives in {}",
            path.display()
        );
        for comic in &comics {
            image_sizes(comic)?;
        }
        Ok(())
    }
}

/// Prints how many images of `comic` have each size, in the order the sizes appear.
fn image_sizes(comic: &Path) -> color_eyre::Result<()> {
    let mut source = Source::open(comic)?;
    let mut sizes: Vec<((u32, u32), Vec<String>)> = Vec::new();
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    for image in source.images().iter() {
        let opened = match &image.path {
            // Only the header is read.
            Some(path) => codec::open(path),
            None => codec::open_bytes(source.read(image)?),
        };
        match opened {
            Ok(opened) => match sizes.iter_mut().find(|(size, _)| *size == opened.size()) {
                Some((_, names)) => names.push(image.name.clone()),
                None => sizes.push((opened.size(), vec![image.name.clone()])),
            },
            Err(error) => failed.push((image.name.clone().into(), error.to_string())),
        }
    }

    if sizes.is_empty() && failed.is_empty() {
        console::warn(&format!("there are no images in {}", comic.display()));
        return Ok(());
    }
    if !sizes.is_empty() {
        let rows: Vec<Vec<Cell>> = sizes
            .iter()
            .map(|((width, height), names)| {
                vec![
                    format!("{width}x{height}").into(),
                    names.len().to_string().into(),
                ]
            })
            .collect();
        let title = format!("Image sizes in {}:", console::file_name(comic));
        console::table(&title, &["size", "images"], &rows);
    }
    for ((width, height), names) in &sizes {
        console::debug(&format!("{width}x{height}:\n{}", names.join("\n")));
    }
    let failed: Vec<Failure> = failed
        .iter()
        .map(|(name, error)| (name.as_path(), error.clone()))
        .collect();
    warn_failed("read", &failed);
    Ok(())
}

fn images_avif(command: AvifQuality) -> color_eyre::Result<()> {
    let (encoder, tune) = (command.encoder, command.tune);
    command.images.quality(
        "AVIF",
        &["avif"],
        &["quality", "quantizer", "base_q_idx"],
        |path| quality::avif(path, encoder, tune),
        |bytes| quality::avif_bytes(bytes, encoder, tune),
    )
}

/// An image passed to [`Nongray::split`]: from disk for a folder, or from memory for an archive.
pub(super) enum PageInput<'a> {
    Path(&'a Path),
    Bytes { name: &'a str, data: Arc<[u8]> },
}

impl Nongray {
    fn run(self) -> color_eyre::Result<()> {
        self.split("read", false, |input| {
            let opened = match input {
                PageInput::Path(path) => codec::open(path)?,
                PageInput::Bytes { data, .. } => codec::open_bytes(data)?,
            };
            Ok(!codec::is_stored_gray(&opened))
        })
    }

    /// Splits off the images that `in_color` says are in color, see [`split_off`]. `verb` is what
    /// could not be done when it fails. `in_place` if it also changes the images.
    pub(super) fn split(
        &self,
        verb: &str,
        in_place: bool,
        in_color: impl Fn(PageInput<'_>) -> color_eyre::Result<bool> + Sync,
    ) -> color_eyre::Result<()> {
        let (recursive, force) = (self.recursive.recursive, self.force.force);
        let output = &self.output.output;
        let mut missed = 0;
        let mut written = HashSet::new();
        // With `--force` the images are moved out.
        let in_place = in_place || force;
        for volume in volumes(&self.folder.path, recursive, Some(output), in_place)? {
            let output = output_for(&volume, output, recursive);
            let source = open_source(&volume)?;
            let images = source.images();
            if images.is_empty() {
                console::warn(&format!("there are no images in {}", volume.display()));
                continue;
            }
            // Made first, as only then is `new/..` seen for the folder it is. Moving an image onto
            // itself would delete it.
            fs::create_dir_all(&output)
                .wrap_err_with(|| format!("cannot make the folder {}", output.display()))?;
            ensure!(
                !same_folder(&volume, &output),
                UsageError("the output folder is the folder the images are in".into())
            );
            let source = Mutex::new(source);
            let results = jobs::run("Checking", &images, self.threads.threads, |image| {
                if let Some(path) = &image.path {
                    return in_color(PageInput::Path(path)).map(|color| (color, None));
                }
                let data: Arc<[u8]> = read_source_bytes(&source, image)?.into();
                let color = in_color(PageInput::Bytes {
                    name: &image.file_name,
                    data: Arc::clone(&data),
                })?;
                Ok((color, color.then_some(data)))
            })?;
            let mut found_paths = Vec::new();
            let mut found_bytes = Vec::new();
            let mut failed: Vec<(String, String)> = Vec::new();
            for (image, result) in images.iter().zip(results) {
                match result {
                    Ok((false, _)) => {}
                    Ok((true, Some(data))) => found_bytes.push((&image.file_name, data)),
                    Ok((true, None)) => {
                        if let Some(path) = &image.path {
                            found_paths.push(path);
                        }
                    }
                    Err(error) => failed.push((image.file_name.clone(), format!("{error:#}"))),
                }
            }
            let name = console::file_name(&volume);
            if found_paths.is_empty() && found_bytes.is_empty() {
                console::done(&format!("No images in color in {name}"));
            } else if !found_bytes.is_empty() {
                split_off_bytes(&found_bytes, &output, force)?;
            } else {
                split_off(&found_paths, &output, force, &mut written)?;
            }
            missed += failed.len();
            let failed: Vec<Failure> = failed
                .iter()
                .map(|(name, error)| (Path::new(name), error.clone()))
                .collect();
            warn_failed(verb, &failed);
        }
        ensure!(missed == 0, "could not {verb} {}", plural(missed, "image"));
        Ok(())
    }
}

/// Copies `images` (from an archive) to `output` without unpacking the archive.
fn split_off_bytes(
    images: &[(&String, Arc<[u8]>)],
    output: &Path,
    force: bool,
) -> color_eyre::Result<()> {
    let mut existing = Vec::new();
    for (name, data) in images {
        let target = output.join(name);
        if target.is_symlink() || (target.exists() && !force) {
            existing.push(target);
            continue;
        }
        write_bytes(&target, data)
            .wrap_err_with(|| format!("cannot write {}", target.display()))?;
    }
    warn_existing(&existing, "");
    console::done(&format!(
        "Copied {} in color to {}",
        plural(images.len() - existing.len(), "image"),
        output.display()
    ));
    Ok(())
}

/// Copies `images` to `output`. With `force` they are moved, over what is there but not over what is
/// in `written`, the files of this run.
fn split_off(
    images: &[&PathBuf],
    output: &Path,
    force: bool,
    written: &mut HashSet<PathBuf>,
) -> color_eyre::Result<()> {
    let mut existing = Vec::new();
    for image in images {
        let target = output.join(image.file_name().unwrap_or_default());
        // `A.png` and `a.png` can be two files where they come from and one file here. The real path
        // is the same for both then.
        let moved_before = target.canonicalize().is_ok_and(|at| written.contains(&at));
        // A link is never written through, as it may lead back to the image that is moved.
        if target.is_symlink() || (target.exists() && !force) || moved_before {
            existing.push(target);
            continue;
        }
        copy_file(image, &target)
            .wrap_err_with(|| format!("cannot copy {} to {}", image.display(), output.display()))?;
        if force {
            written.insert(target.canonicalize()?);
            fs::remove_file(image)
                .wrap_err_with(|| format!("copied {}, but cannot delete it", image.display()))?;
        }
    }
    warn_existing(&existing, "");
    console::done(&format!(
        "{} {} in color to {}",
        if force { "Moved" } else { "Copied" },
        plural(images.len() - existing.len(), "image"),
        output.display()
    ));
    Ok(())
}

impl Images {
    fn quality<const N: usize>(
        self,
        label: &str,
        extensions: &[&str],
        headers: &[&str; N],
        from_path: impl Fn(&Path) -> Result<[String; N], codec::ImageError> + Sync,
        from_bytes: impl Fn(&[u8]) -> Result<[String; N], codec::ImageError> + Sync,
    ) -> color_eyre::Result<()> {
        let kind = Some((label, extensions));
        self.list(
            kind,
            "read the quality of",
            headers,
            |source, image| match &image.path {
                Some(path) => Ok(from_path(path)?),
                None => Ok(from_bytes(&read_source_bytes(source, image)?)?),
            },
        )
    }

    fn broken(self) -> color_eyre::Result<()> {
        for volume in volumes(&self.folder.path, self.recursive.recursive, None, false)? {
            let name = console::file_name(&volume);
            let source = match open_source(&volume) {
                Ok(source) => source,
                Err(error) if error.is::<console::Interrupted>() || error.is::<UsageError>() => {
                    return Err(error);
                }
                // Being told is what this is for.
                Err(error) => {
                    console::warn(&format!("cannot open {name}: {error:#}"));
                    continue;
                }
            };
            let images = source.images();
            if images.is_empty() {
                console::warn(&format!("there are no images in {}", volume.display()));
                continue;
            }
            let source = Mutex::new(source);
            let results = jobs::run("Checking", &images, self.threads.threads, |image| {
                open_from_source(&source, image)?.load()?;
                Ok::<_, color_eyre::Report>(())
            })?;
            let broken: Vec<String> = images
                .iter()
                .zip(results)
                .filter_map(|(image, result)| {
                    let error = result.err()?;
                    Some(format!("{}: {error}", image.file_name))
                })
                .collect();
            if broken.is_empty() {
                console::done(&format!("No broken images in {name}"));
            } else {
                console::warn(&format!(
                    "{} in {name}:\n{}",
                    plural(broken.len(), "broken image"),
                    broken.join("\n")
                ));
            }
        }
        Ok(())
    }

    /// Prints a row for each image, or only for those with the label and extensions in `kind`.
    pub(super) fn list<const N: usize>(
        self,
        kind: Option<(&str, &[&str])>,
        verb: &str,
        headers: &[&str; N],
        estimate: impl Fn(&Mutex<Source>, &ArchiveImage) -> color_eyre::Result<[String; N]> + Sync,
    ) -> color_eyre::Result<()> {
        let headers = [&["image"], headers.as_slice()].concat();
        for volume in volumes(&self.folder.path, self.recursive.recursive, None, false)? {
            let name = console::file_name(&volume);
            let source = open_source(&volume)?;
            let all = source.images();
            let any = !all.is_empty();
            let images: Vec<_> = match kind {
                Some((_, extensions)) => all
                    .iter()
                    .filter(|image| {
                        extensions
                            .iter()
                            .any(|known| image.extension.eq_ignore_ascii_case(known))
                    })
                    .cloned()
                    .collect(),
                None => all.to_vec(),
            };
            if images.is_empty() {
                if let Some((label, _)) = kind.filter(|_| any) {
                    console::warn(&format!("there are no {label} images in {name}"));
                } else if !any {
                    console::warn(&format!("there are no images in {}", volume.display()));
                }
                continue;
            }
            let source = Mutex::new(source);
            let results = jobs::run("Checking", &images, self.threads.threads, |image| {
                estimate(&source, image)
            })?;
            let noun = kind.map_or("image".into(), |(label, _)| format!("{label} image"));
            let mut rows: Vec<Vec<Cell>> = Vec::new();
            let mut failed: Vec<(String, String)> = Vec::new();
            for (image, result) in images.iter().zip(results) {
                match result {
                    Ok(found) => {
                        let mut row = vec![image.file_name.clone().into()];
                        row.extend(found.map(Cell::from));
                        rows.push(row);
                    }
                    Err(error) => failed.push((image.file_name.clone(), error.to_string())),
                }
            }
            if !rows.is_empty() {
                let count = plural(rows.len(), &noun);
                console::table(&format!("{count} in {name}:"), &headers, &rows);
            }
            let failed: Vec<Failure> = failed
                .iter()
                .map(|(name, error)| (Path::new(name), error.clone()))
                .collect();
            warn_failed(verb, &failed);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moved_image_is_not_replaced_by_the_next() {
        let work = tempfile::TempDir::new().unwrap();
        let path = |name: &str| work.path().join(name);
        for folder in ["a", "b", "out"] {
            fs::create_dir(path(folder)).unwrap();
        }
        let images = [path("a/p1.png"), path("b/p1.png"), path("b/P1.png")];
        fs::write(&images[0], "first").unwrap();
        fs::write(&images[1], "second").unwrap();
        // What was there before is replaced.
        fs::write(path("out/p1.png"), "old").unwrap();

        let mut written = HashSet::new();
        let mut split = |image| split_off(&[image], &path("out"), true, &mut written).unwrap();
        split(&images[0]);
        split(&images[1]);
        assert_eq!(fs::read(path("out/p1.png")).unwrap(), b"first");
        assert_eq!(fs::read(&images[1]).unwrap(), b"second");

        // In other case it is the same file on some systems, and moved on the others.
        fs::rename(&images[1], &images[2]).unwrap();
        split(&images[2]);
        assert_eq!(fs::read(path("out/p1.png")).unwrap(), b"first");
        let kept = [images[2].clone(), path("out/P1.png")];
        assert!(
            kept.iter()
                .any(|kept| fs::read(kept).is_ok_and(|data| data == b"second"))
        );
    }
}
