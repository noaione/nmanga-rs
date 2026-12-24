//! `pgrt peek`, which needs no GPU.

use std::fs;
use std::path::{Path, PathBuf};

use anstyle::AnsiColor;
use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::archive::natural_cmp;
use nmanga_infer::package::{self, PackageModelInfo};

use crate::commands::plural;
use crate::console::{self, Cell};
use crate::options::existing_path;

#[derive(Debug, Args)]
pub struct Peek {
    /// Packages, or folders of them
    #[arg(value_name = "MODEL", required = true, value_parser = existing_path())]
    models: Vec<PathBuf>,
}

/// The packages in `folder`, in natural order.
fn packages_in(folder: &Path) -> color_eyre::Result<Vec<PathBuf>> {
    let failed = || format!("cannot list {}", folder.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).wrap_err_with(failed)? {
        let path = entry.wrap_err_with(failed)?.path();
        let extension = path.extension().unwrap_or_default();
        if extension.eq_ignore_ascii_case("ummodel") && path.is_file() {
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
                models.extend(packages_in(&path)?);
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
