//! `pgrt peek` and `pgrt to-ummodel`, which need no GPU.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use anstyle::AnsiColor;
use clap::Args;
use clap::builder::PossibleValuesParser;
use color_eyre::eyre::{WrapErr, bail, ensure};
use nmanga_core::archive::natural_cmp;
use nmanga_infer::package::{self, CHECKPOINT_EXTENSIONS, ModelFamily, PackageModelInfo};

use crate::commands::plural;
use crate::console::Cell;
use crate::options::{OutputFolderArg, existing_path};
use crate::{UsageError, console};

#[derive(Debug, Args)]
pub struct Peek {
    /// Packages, or folders of them
    #[arg(value_name = "MODEL", required = true, value_parser = existing_path())]
    models: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ToUmmodel {
    /// A `.safetensors`, `.pth`, `.pt` or `.ckpt` checkpoint, or a folder of them
    #[arg(value_name = "PATH", value_parser = existing_path())]
    path: PathBuf,
    /// Fail unless the checkpoint is of this family
    #[arg(short, long, value_parser = PossibleValuesParser::new(ModelFamily::ALL.map(ModelFamily::name)))]
    kernel: Option<String>,
    #[command(flatten)]
    output: OutputFolderArg,
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|extension| {
        extensions
            .iter()
            .any(|wanted| extension.eq_ignore_ascii_case(wanted))
    })
}

/// The files of `folder` with one of `extensions`, in natural order.
fn files_in(folder: &Path, extensions: &[&str]) -> color_eyre::Result<Vec<PathBuf>> {
    let failed = || format!("cannot list {}", folder.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).wrap_err_with(failed)? {
        let path = entry.wrap_err_with(failed)?.path();
        if has_extension(&path, extensions) && path.is_file() {
            files.push(path);
        }
    }
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(files)
}

fn show(info: &PackageModelInfo) {
    let rows: Vec<Vec<Cell>> = package::facts(info)
        .into_iter()
        .map(|(label, value)| {
            let value = match label {
                "state" if info.supported() => Cell::new(AnsiColor::Green.on_default(), value),
                "state" | "problem" => Cell::new(AnsiColor::Yellow.on_default(), value),
                _ => value.into(),
            };
            vec![label.into(), value]
        })
        .collect();
    let title = format!("{}:", info.path.display());
    console::table(&title, &["field", "value"], &rows);
}

impl Peek {
    pub fn run(self) -> color_eyre::Result<()> {
        let mut models = Vec::new();
        for path in self.models {
            if path.is_dir() {
                models.extend(files_in(&path, &["ummodel"])?);
            } else {
                models.push(path);
            }
        }
        ensure!(!models.is_empty(), "there are no .ummodel packages there");

        let mut failed = 0;
        for model in &models {
            match package::read(model) {
                Ok(info) => {
                    show(&info);
                    failed += usize::from(!info.supported());
                }
                Err(error) => {
                    console::error(&format!("cannot read {}\n{error}", model.display()));
                    failed += 1;
                }
            }
        }
        ensure!(
            failed == 0,
            "cannot use {failed} of {}",
            plural(models.len(), "package")
        );
        Ok(())
    }
}

impl ToUmmodel {
    pub fn run(self) -> color_eyre::Result<()> {
        let path = &self.path;
        let accepted = CHECKPOINT_EXTENSIONS.map(|e| format!(".{e}")).join(", ");
        let checkpoints = if path.is_dir() {
            files_in(path, &CHECKPOINT_EXTENSIONS)?
        } else {
            ensure!(
                has_extension(path, &CHECKPOINT_EXTENSIONS),
                UsageError(format!(
                    "{} is not one of: {accepted}",
                    console::file_name(path)
                ))
            );
            vec![path.clone()]
        };
        ensure!(
            !checkpoints.is_empty(),
            "there are no {accepted} checkpoints in {}",
            path.display()
        );

        // Names that differ only in case are one file on macOS and Windows.
        let mut taken = HashMap::new();
        let mut planned = Vec::new();
        for checkpoint in &checkpoints {
            let package = checkpoint.with_extension("ummodel");
            let package = match &self.output.output {
                Some(output) => output.join(package.file_name().unwrap_or_default()),
                None => package,
            };
            let name = console::file_name(&package);
            if let Some(first) = taken.insert(name.to_lowercase(), checkpoint) {
                bail!(
                    "two checkpoints would both be packed into {name}\nfirst:  {}\nsecond: {}\n\
                     Nothing was written. Rename or move one of them and run this again.",
                    first.display(),
                    checkpoint.display()
                );
            }
            planned.push((checkpoint, package, name));
        }
        if let Some(output) = &self.output.output {
            fs::create_dir_all(output)
                .wrap_err_with(|| format!("cannot make {}", output.display()))?;
        }

        let mut failed = 0;
        for (checkpoint, package, name) in planned {
            // A link to nowhere is something too.
            if package.exists() || package.is_symlink() {
                console::skipped(&format!("{name} already exists, skipping it"));
                continue;
            }
            let from = console::file_name(checkpoint);
            console::info(&format!("Packing {from} into {name}"));
            match package::export(checkpoint, &package, self.kernel.as_deref()) {
                Ok(info) => show(&info),
                Err(error) => {
                    console::error(&format!("cannot pack {from}\n{error}"));
                    failed += 1;
                }
            }
        }
        ensure!(
            failed == 0,
            "could not pack {failed} of {}",
            plural(checkpoints.len(), "checkpoint")
        );
        Ok(())
    }
}
