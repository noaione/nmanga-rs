//! `optimize`, from `cli/image_optimizer.py`.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::export::write_bytes;
use nmanga_image::codec;
use nmanga_image::optimize::{Kind, optimize};

use super::{Failure, images_in, plural, volumes, warn_failed};
use crate::options::{FolderArg, INPUT, ShortThreadsArg};
use crate::{console, jobs};

/// The preset of oxipng for PNG. The next one takes twice as long for 1 or 2%.
const LEVEL: u8 = 1;

#[derive(Debug, Args)]
pub struct Optimize {
    #[command(flatten)]
    folder: FolderArg,
    /// Spend more effort on PNG, and re-encode a JPEG at quality 97 when that is smaller
    #[arg(long, alias = "ax")]
    aggressive: bool,
    /// oxipng preset for PNG files, higher values spend longer for smaller files
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE 0<=x<=6",
        value_parser = clap::value_parser!(u8).range(0..=6),
        allow_negative_numbers = true,
        default_value_t = LEVEL
    )]
    level: u8,
    #[command(flatten)]
    threads: ShortThreadsArg,
    /// Do each folder with images inside of the folder instead of the folder itself
    #[arg(short, long, help_heading = INPUT)]
    recursive: bool,
}

impl Optimize {
    pub fn run(self) -> color_eyre::Result<()> {
        let recursive = self.recursive;
        let mut failed = 0;
        for folder in volumes(&self.folder.path, recursive, None, true)? {
            if recursive {
                console::info(&format!("Processing {}", console::file_name(&folder)));
            }
            failed += optimize_images(&folder, self.threads.threads, self.aggressive, self.level)?;
        }
        ensure!(
            failed == 0,
            "could not optimize {}",
            plural(failed, "image")
        );
        Ok(())
    }
}

/// Optimizes the images of a release without changing a pixel.
pub(super) fn optimize_release(folder: &Path, threads: u32) -> color_eyre::Result<()> {
    optimize_images(folder, threads, false, LEVEL).map(|_| ())
}

/// Gives how many images could not be optimized. They were warned about.
fn optimize_images(
    folder: &Path,
    threads: u32,
    aggressive: bool,
    level: u8,
) -> color_eyre::Result<usize> {
    let images = images_in(folder)?;
    let targets: Vec<(PathBuf, Kind)> = images
        .iter()
        .filter_map(|image| Some((image.clone(), Kind::of(image)?)))
        .collect();
    if targets.is_empty() {
        if !images.is_empty() {
            console::warn(&format!(
                "there are no PNG or JPEG images in {}",
                folder.display()
            ));
        }
        return Ok(0);
    }

    let results = jobs::run("Optimizing", &targets, threads, |(path, kind)| {
        let data = fs::read(path).wrap_err("cannot read the file")?;
        // Only reads the header, for the speed. Without it the file can still get smaller.
        if let Ok(image) = codec::open_bytes(data.clone()) {
            jobs::count(image.size());
        }
        let before = data.len();
        let best = optimize(data, *kind, aggressive, level)?;
        if best.len() < before {
            write_bytes(path, &best).wrap_err("cannot write the file")?;
        }
        color_eyre::Result::<_>::Ok((before, best.len()))
    })?;

    let (mut before, mut after, mut smaller) = (0, 0, 0);
    let mut failed: Vec<Failure> = Vec::new();
    for ((path, _), result) in targets.iter().zip(results) {
        match result {
            Ok((old, new)) => {
                before += old;
                after += new;
                smaller += usize::from(new < old);
            }
            Err(error) => failed.push((path, format!("{error:#}"))),
        }
    }
    let worked = targets.len() - failed.len();
    if worked > 0 {
        let saved = before - after;
        let skipped = match images.len() - targets.len() {
            0 => String::new(),
            count => format!(", skipped {count} that are not PNG or JPEG"),
        };
        console::done(&format!(
            "Optimized {smaller} of {}, saved {} ({:.2}%){skipped}",
            plural(worked, "image"),
            bytes(saved),
            saved as f64 / before.max(1) as f64 * 100.0
        ));
    }
    warn_failed("optimize", &failed);
    Ok(failed.len())
}

/// `512 B`, `1.50 KB`.
pub(super) fn bytes(size: usize) -> String {
    let mut value = size as f64;
    if size < 1024 {
        return format!("{size} B");
    }
    let mut unit = "KB";
    value /= 1024.0;
    for next in ["MB", "GB"] {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next;
    }
    format!("{value:.2} {unit}")
}

#[cfg(test)]
mod tests {
    use super::bytes;

    #[test]
    fn sizes() {
        for (size, text) in [
            (0, "0 B"),
            (1023, "1023 B"),
            (1536, "1.50 KB"),
            (5 << 20, "5.00 MB"),
            (3 << 40, "3072.00 GB"),
        ] {
            assert_eq!(bytes(size), text);
        }
    }
}
