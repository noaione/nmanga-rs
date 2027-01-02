//! `lookup colorama`, from `cli/lookup.py`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::rename::rename_no_replace;
use nmanga_image::codec;
use nmanga_image::color::{self, Model};

use super::lookup::{Nongray, PageInput};
use super::plural;
use crate::options::existing_file;
use crate::{UsageError, console, jobs};

#[derive(Debug, Args)]
pub struct Colorama {
    #[command(flatten)]
    split: Nongray,
    /// The `.mclrpack` model that says what is in color, instead of comparing the channels
    #[arg(long, alias = "clm", value_name = "FILE", value_parser = existing_file())]
    color_model: Option<PathBuf>,
    /// Turn the lossless images (PNG, BMP and TIFF) that are not in color, and not stored in gray,
    /// into gray PNG images. The originals go into `backup`, or with `--force` they are replaced
    #[arg(long, alias = "gr")]
    force_gray: bool,
}

pub(super) fn color_model(path: &Path) -> Result<Model, UsageError> {
    Model::from_file(path).map_err(|error| {
        UsageError(format!(
            "{} is not a `.mclrpack` color model: {error}",
            path.display()
        ))
    })
}

impl Colorama {
    pub fn run(self) -> color_eyre::Result<()> {
        let model = self.color_model.as_deref().map(color_model).transpose()?;
        let (recursive, force) = (self.split.recursive.recursive, self.split.force.force);
        let converted = AtomicUsize::new(0);
        let naming = Mutex::new(());
        let verb = if self.force_gray {
            "read or convert"
        } else {
            "read"
        };
        let result = self.split.split(verb, self.force_gray, |input| {
            let (name, image, folder_path) = match input {
                PageInput::Path(path) => (console::file_name(path), jobs::open(path)?, Some(path)),
                PageInput::Bytes { name, data } => (name.to_owned(), jobs::open_bytes(data)?, None),
            };
            let (color, confidence) = color::detect(&image, model.as_ref())?;
            if let Some(confidence) = confidence {
                console::debug(&format!(
                    "{name}: {}, {confidence:.2}% sure",
                    if color { "in color" } else { "not in color" }
                ));
            }
            if let Some(path) = folder_path {
                // With `--recursive` the originals of an earlier run are a folder like the others.
                let originals =
                    recursive && path.parent().is_some_and(|dir| dir.ends_with("backup"));
                // The others would only get bigger as PNG.
                let lossless = path.extension().is_some_and(|extension| {
                    let extension = extension.to_string_lossy().to_lowercase();
                    matches!(extension.as_str(), "png" | "bmp" | "tif" | "tiff")
                });
                if self.force_gray
                    && lossless
                    && !color
                    && !originals
                    && !codec::is_stored_gray(&image)
                {
                    // The other frames would be lost.
                    ensure!(
                        image.n_frames() == 1,
                        "cannot turn an image with several frames gray"
                    );
                    let data = codec::encode_png(&codec::to_gray(&image)?)?;
                    replace_with_gray(path, &data, force, &naming)
                        .wrap_err("cannot turn it gray")?;
                    converted.fetch_add(1, Ordering::Relaxed);
                }
            }
            Ok(color)
        });
        let converted = converted.into_inner();
        if converted > 0 {
            let kept = if force {
                ""
            } else {
                ", the originals are in `backup`"
            };
            console::done(&format!("Turned {} gray{kept}", plural(converted, "image")));
        }
        result
    }
}

/// Puts `data`, the gray form of `from`, next to it as a PNG. The original is moved into `backup`,
/// or with `force` it is gone.
///
/// The new file is complete before the original is touched, and no other file is replaced.
fn replace_with_gray(
    from: &Path,
    data: &[u8],
    force: bool,
    naming: &Mutex<()>,
) -> color_eyre::Result<()> {
    let png = from
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"));
    let to = if png {
        from.to_path_buf()
    } else {
        from.with_extension("png")
    };
    let mut new = tempfile::Builder::new()
        .prefix(".nmanga-")
        .suffix(".tmp")
        .tempfile_in(from.parent().unwrap_or(Path::new(".")))?;
    new.write_all(data)?;
    new.as_file()
        .set_permissions(fs::metadata(from)?.permissions())?;
    // It may be the only copy in a moment.
    new.as_file().sync_all()?;
    // Closed, as not every system can rename an open file.
    let new = new.into_temp_path();

    // Not every file system can refuse to replace a file in one step.
    let _naming = naming.lock().unwrap_or_else(PoisonError::into_inner);
    if png && force {
        new.persist(from)?;
        return Ok(());
    }
    ensure!(
        png || !to.exists(),
        "{} exists already",
        console::file_name(&to)
    );
    let backup = from.with_file_name("backup");
    let kept = backup.join(from.file_name().unwrap_or_default());
    let take_original = || -> color_eyre::Result<()> {
        if force {
            fs::remove_file(from).wrap_err("cannot delete the original")?;
        } else {
            fs::create_dir_all(&backup).wrap_err("cannot make the folder `backup`")?;
            rename_no_replace(from, &kept).wrap_err("cannot move the original into `backup`")?;
        }
        Ok(())
    };
    if png {
        // The new file needs the name of the original.
        take_original()?;
        if let Err(error) = rename_no_replace(&new, &to) {
            rename_no_replace(&kept, from).wrap_err("the original is left in `backup`")?;
            return Err(error.into());
        }
    } else {
        rename_no_replace(&new, &to)
            .wrap_err_with(|| format!("cannot write {}", console::file_name(&to)))?;
        if let Err(error) = take_original() {
            fs::remove_file(&to)?;
            return Err(error);
        }
    }
    Ok(())
}
